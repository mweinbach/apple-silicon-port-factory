//! Static DXIL / DXBC (SM 4/5) / shader-manifest (`records.aw2m`) hazard and
//! native-readiness auditor (`shader-audit`).
//!
//! Fast pass (always on):
//! - Container parse, MD5 checksum verification, duplicate chunk detection.
//! - Shader model / profile distribution (`SM >= 6.7` above our `0x66` cap, SM 4/5 FXC,
//!   DXR libraries, work-graph `Node` shaders).
//! - Full `SFI0` feature-flag risk taxonomy (`Doubles`, `ROVs`, `ShadingRate`,
//!   `TypedUAVLoadAdditionalFormats`, 64-bit atomics, `SamplerFeedback`, `TiledResources`,
//!   `WriteableMSAATextures`, `WaveMMA`, SM 6.6 direct heap indexing, `WaveOps`, etc.).
//! - `PSV0` expected wave lane count (flags non-32 Apple Silicon SIMD assumptions),
//!   unbounded descriptor arrays, `RWTexture3D` / `RWTexture2DArray` UAVs, counter UAVs,
//!   multi-texture-UAV compute stages, and PS depth/stencil/coverage exports.
//! - `RDAT` DXR library export checks (colliding hit-stage names, malformed global root).
//! - `records.aw2m` manifest integrity (torn tail, missing/corrupt DXIL or RTS0 blobs,
//!   stale raster `CompileOptions` missing `VERTEX_POSITION_INF_TO_NAN`).
//!
//! Deep pass (`--deep` / `--check-native`):
//! - Parallel `native_dxil::translate` / `native_dxbc::translate` across standalone CS/VS/PS
//!   (deduplicated unsupported/error burn-down list for retiring Apple MSC).
//! - Scans translated MSL & reflection for: `±Inf`/`NaN` literals in raster `SV_Position`
//!   (verifying whether `pf_pos_f32*` sanitized them!), unguarded `RWTexture3D` writes
//!   (heuristic), `read_write` UAV textures, `UavOrdering` device-fence gaps,
//!   `globally_coherent` / `atomic` / `raster_ordered` UAVs, `GroupRefinement`s,
//!   `FragmentGradient` masked/unmarked-index sites, `nonuniform` indexing,
//!   threadgroup size `> 1024` or not a multiple of 32, large `threadgroup` memory
//!   (`> 32 KiB`), `discard_fragment` + derivatives, and `isnan`/`isinf` inside fast-math bodies.
//! - Optional `--compile-msl` (macOS): compiles translated MSL directly with
//!   `MTLDevice::newLibraryWithSource` (no `xcrun metal` required).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use anyhow::{Context, Result};
use dxil_metal::dxbc::{self, Container, ProgramKind, FOURCC_RTS0};
use dxil_metal::manifest::{Manifest, ManifestKind};
use dxil_metal::native_dxil::{self, GroupRefinement, Profile as NativeProfile, ResourceKind};
use dxil_metal::root_signature::flags as rs_flags;
use dxil_metal::signature::{read_signature, SignatureKind};
use dxil_metal::{
    compat, CompileOptions, CompileRequest, DescriptorRangeType, InputTopology, RootParameter,
    RootParameterKind, RootSignature, RootSignatureDesc, RootSignatureVersion, ShaderStage,
    StageInfo,
};

use super::{normalize_error, AuditReport, Bucket, Finding, SectionSummary, Severity};
use crate::json_output::JsonValue;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AuditProfile {
    #[default]
    Strict,
    Compat,
    Both,
}

impl AuditProfile {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "strict" => Some(Self::Strict),
            "compat" => Some(Self::Compat),
            "both" => Some(Self::Both),
            _ => None,
        }
    }

    fn profiles(self) -> &'static [(NativeProfile, &'static str)] {
        match self {
            Self::Strict => &[(NativeProfile::Strict, "strict")],
            Self::Compat => &[(NativeProfile::Compat, "compat")],
            Self::Both => &[
                (NativeProfile::Strict, "strict"),
                (NativeProfile::Compat, "compat"),
            ],
        }
    }
}

#[derive(Debug, Clone)]
pub struct ShaderAuditOptions {
    pub deep: bool,
    pub profile: AuditProfile,
    pub compile_msl: bool,
    pub embedded: bool,
    pub jobs: usize,
    pub max_samples: usize,
}

impl Default for ShaderAuditOptions {
    fn default() -> Self {
        Self {
            deep: false,
            profile: AuditProfile::Strict,
            compile_msl: false,
            embedded: false,
            jobs: 0,
            max_samples: 8,
        }
    }
}

struct ShaderJob {
    label: String,
    bytes: Vec<u8>,
    root_sig_blob: Option<Vec<u8>>,
    options: Option<CompileOptions>,
    entry_point: Option<String>,
}

#[derive(Default)]
struct WorkerAcc {
    total: u64,
    dxil: u64,
    dxbc_sm45: u64,
    spirv_or_other: u64,
    parse_errors: u64,
    deep_attempted: u64,
    deep_ok: u64,
    deep_unsupported: u64,
    deep_invalid: u64,
    msl_compiled_ok: u64,
    msl_compiled_fail: u64,
    profiles: BTreeMap<String, u64>,
    buckets: BTreeMap<String, Bucket>,
    native_errors: BTreeMap<String, Bucket>,
    msl_errors: BTreeMap<String, Bucket>,
}

impl WorkerAcc {
    fn record(&mut self, id: &str, max_samples: usize, sample: impl FnOnce() -> String) {
        self.buckets
            .entry(id.to_string())
            .or_default()
            .record(max_samples, sample);
    }

    fn merge(&mut self, other: WorkerAcc, max_samples: usize) {
        self.total += other.total;
        self.dxil += other.dxil;
        self.dxbc_sm45 += other.dxbc_sm45;
        self.spirv_or_other += other.spirv_or_other;
        self.parse_errors += other.parse_errors;
        self.deep_attempted += other.deep_attempted;
        self.deep_ok += other.deep_ok;
        self.deep_unsupported += other.deep_unsupported;
        self.deep_invalid += other.deep_invalid;
        self.msl_compiled_ok += other.msl_compiled_ok;
        self.msl_compiled_fail += other.msl_compiled_fail;
        for (k, v) in other.profiles {
            *self.profiles.entry(k).or_insert(0) += v;
        }
        for (k, b) in other.buckets {
            self.buckets.entry(k).or_default().merge(b, max_samples);
        }
        for (k, b) in other.native_errors {
            self.native_errors
                .entry(k)
                .or_default()
                .merge(b, max_samples);
        }
        for (k, b) in other.msl_errors {
            self.msl_errors.entry(k).or_default().merge(b, max_samples);
        }
    }
}

fn sfi_spec(name: &str) -> Option<(&'static str, Severity, &'static str, Option<&'static str>)> {
    Some(match name {
        "Doubles" | "11_1_DoubleExtensions" => (
            "sfi_doubles",
            Severity::Warn,
            "Shader uses IEEE-754 fp64 (doubles); Apple Silicon GPUs lack native fp64 and rely on bitcode lowering",
            None,
        ),
        "ROVs" => (
            "sfi_rovs",
            Severity::Warn,
            "Shader uses Rasterizer Order Views (Metal raster order group 0)",
            None,
        ),
        "ShadingRate" => (
            "sfi_vrs",
            Severity::Warn,
            "Shader uses Variable Rate Shading (SV_ShadingRate)",
            None,
        ),
        "SamplerFeedback" => (
            "sfi_sampler_feedback",
            Severity::Warn,
            "Shader uses Sampler Feedback (not natively exposed on Metal)",
            None,
        ),
        "TiledResources" => (
            "sfi_tiled_resources",
            Severity::Warn,
            "Shader uses Tiled/Sparse Resource residency intrinsics (CheckAccessFullyMapped)",
            None,
        ),
        "WriteableMSAATextures" => (
            "sfi_writeable_msaa",
            Severity::Warn,
            "Shader declares writeable MSAA textures",
            None,
        ),
        "WaveMMA" => (
            "sfi_wave_mma",
            Severity::Warn,
            "Shader uses SM 6.8+ WaveMMA intrinsics",
            None,
        ),
        "AtomicInt64OnTypedResource"
        | "AtomicInt64OnGroupShared"
        | "AtomicInt64OnDescriptorHeapResource" => (
            "sfi_atomic_int64",
            Severity::Warn,
            "Shader uses 64-bit integer atomics",
            None,
        ),
        "TypedUAVLoadAdditionalFormats" => (
            "sfi_typed_uav_load_additional",
            Severity::Info,
            "Shader performs typed UAV loads on additional formats (e.g. R11G11B10F/RGBA16F read-modify-write)",
            Some("If narrow-float UAV passes flicker on static frames, check with `PORT_DIAG_HAZARD_AUDIT=<frame>`."),
        ),
        "InnerCoverage" => (
            "sfi_inner_coverage",
            Severity::Warn,
            "Shader uses conservative-rasterization SV_InnerCoverage",
            None,
        ),
        "StencilRef" => (
            "sfi_stencil_ref",
            Severity::Info,
            "Shader exports SV_StencilRef from pixel stage",
            None,
        ),
        "Barycentrics" => (
            "sfi_barycentrics",
            Severity::Info,
            "Shader reads SV_Barycentrics",
            None,
        ),
        "ViewID" => (
            "sfi_view_id",
            Severity::Warn,
            "Shader reads SV_ViewID (view instancing)",
            None,
        ),
        "ViewportAndRTArrayIndexFromAnyShader" => (
            "sfi_vp_rt_index_any_stage",
            Severity::Info,
            "Shader outputs SV_ViewportArrayIndex / SV_RenderTargetArrayIndex from VS/DS",
            None,
        ),
        "DerivativesInMeshAndAmpShaders" => (
            "sfi_deriv_mesh_amp",
            Severity::Warn,
            "Shader uses quad derivatives inside mesh/amplification stages",
            None,
        ),
        "SampleCmpGradientOrBias" => (
            "sfi_sample_cmp_grad_bias",
            Severity::Info,
            "Shader uses SampleCmpGrad / SampleCmpBias (SM 6.8)",
            None,
        ),
        "AdvancedTextureOps" => (
            "sfi_advanced_texture_ops",
            Severity::Warn,
            "Shader uses SM 6.7+ AdvancedTextureOps (raw gather / programmable MSAA / writable MSAA)",
            None,
        ),
        "Level9ComparisonFiltering" => (
            "sfi_level9_cmp",
            Severity::Info,
            "Shader flags Level 9 comparison filtering",
            None,
        ),
        "ResourceDescriptorHeapIndexing" | "SamplerDescriptorHeapIndexing" => (
            "sfi_sm66_direct_heap",
            Severity::Info,
            "Shader uses SM 6.6 ResourceDescriptorHeap / SamplerDescriptorHeap dynamic indexing",
            None,
        ),
        "WaveOps" => (
            "sfi_wave_ops",
            Severity::Info,
            "Shader uses SM 6.0+ Wave intrinsics (Apple Silicon SIMD width is 32)",
            None,
        ),
        "Int64Ops" => (
            "sfi_int64_ops",
            Severity::Info,
            "Shader uses 64-bit integer arithmetic",
            None,
        ),
        "Native16BitOps" => (
            "sfi_native_16bit",
            Severity::Info,
            "Shader uses native 16-bit arithmetic (`enable-16bit-types`)",
            None,
        ),
        "MinimumPrecision" => (
            "sfi_min_precision",
            Severity::Info,
            "Shader uses `min16float` / `min16int` minimum-precision types",
            None,
        ),
        "Raytracing_Tier_1_1" => (
            "sfi_rt_tier_1_1",
            Severity::Info,
            "Shader uses DXR Tier 1.1 features (inline RayQuery / indirect trace)",
            None,
        ),
        "UAVsAtEveryStage" => (
            "sfi_uavs_every_stage",
            Severity::Info,
            "Shader accesses UAVs from non-CS/non-PS raster stages",
            None,
        ),
        "64UAVs" => (
            "sfi_64_uavs",
            Severity::Info,
            "Shader declares > 8 (up to 64) UAV slots",
            None,
        ),
        "11_1_ShaderExtensions" => (
            "sfi_11_1_ext",
            Severity::Info,
            "Shader uses D3D 11.1 `msad4` / shader extensions",
            None,
        ),
        _ => return None,
    })
}

fn kind_to_stage(kind: ProgramKind) -> Option<ShaderStage> {
    Some(match kind {
        ProgramKind::Pixel => ShaderStage::Fragment,
        ProgramKind::Vertex => ShaderStage::Vertex,
        ProgramKind::Geometry => ShaderStage::Geometry,
        ProgramKind::Hull => ShaderStage::Hull,
        ProgramKind::Domain => ShaderStage::Domain,
        ProgramKind::Compute => ShaderStage::Compute,
        ProgramKind::Mesh => ShaderStage::Mesh,
        ProgramKind::Amplification => ShaderStage::Amplification,
        _ => return None,
    })
}

/// Slice emitted MSL starting at the main entry-point qualifier so checks ignore
/// our safe-math / `pf_pos_f32*` helper preamble.
fn msl_entry_body(msl: &str) -> &str {
    let markers = [
        "\nkernel ",
        "\nvertex ",
        "\nfragment ",
        "\n[[mesh]]",
        "\n[[object]]",
        "\n[[max_total_threads_per_threadgroup",
    ];
    let mut best: Option<usize> = None;
    for m in markers {
        if let Some(pos) = msl.find(m) {
            best = Some(best.map_or(pos, |b| b.min(pos)));
        }
    }
    best.map_or(msl, |i| &msl[i..])
}

/// Estimate static `threadgroup` array bytes declared inside emitted MSL (heuristic).
fn estimate_tgsm_bytes(msl: &str) -> usize {
    let mut total = 0usize;
    for line in msl.lines() {
        let t = line.trim();
        if !t.starts_with("threadgroup ") || !t.ends_with(';') || t.contains('*') {
            continue;
        }
        let elem = if t.contains("uint4") || t.contains("float4") || t.contains("int4") {
            16
        } else if t.contains("uint2") || t.contains("float2") || t.contains("int2") || t.contains("ulong") {
            8
        } else if t.contains("ushort") || t.contains("short") || t.contains("half") {
            2
        } else if t.contains("uchar") || t.contains("char") {
            1
        } else {
            4
        };
        let mut prod: usize = elem;
        let mut rest = t;
        let mut saw_bracket = false;
        while let Some(l) = rest.find('[') {
            rest = &rest[l + 1..];
            let Some(r) = rest.find(']') else { break };
            let inner = rest[..r].trim().trim_end_matches(|c| c == 'u' || c == 'U' || c == 'l' || c == 'L');
            if let Ok(n) = inner.parse::<usize>() {
                prod = prod.saturating_mul(n);
                saw_bracket = true;
            }
            rest = &rest[r + 1..];
        }
        if saw_bracket {
            total = total.saturating_add(prod);
        }
    }
    total
}

fn is_strict_helper_def(trimmed: &str) -> Option<&'static str> {
    if trimmed.contains("struct PFRayQuery") {
        return Some("PFRayQuery");
    }
    let is_fn_def = trimmed.contains('(')
        && !trimmed.ends_with(';')
        && (trimmed.contains("inline ") || trimmed.starts_with("static "));
    if !is_fn_def {
        return None;
    }
    for sym in [
        "width_sw(",
        "store_sw(",
        "pf_sw_read(",
        "pf_sw_write(",
        "pf_filter_lod(",
        "pf_cube_",
        "pf_ufloat(",
        "pf_encode(",
        "pf_decode(",
        "pf_dtof(",
        "pf_ftod(",
        // Scalar signatures match native_dxil's strict clamp/isnan helpers without
        // flagging native_dxbc's intentionally-fast `pf_ftou(float4)`/`pf_ftoi(float4)`.
        "pf_ftou(float ",
        "pf_ftoi(float ",
    ] {
        if trimmed.contains(sym) {
            return Some(sym.trim_end_matches('('));
        }
    }
    None
}

fn inspect_msl(
    acc: &mut WorkerAcc,
    label: &str,
    stage: ShaderStage,
    msl: &str,
    has_tex3d_write: bool,
    max_samples: usize,
) {
    let body = msl_entry_body(msl);
    let body_offset = body.as_ptr() as usize - msl.as_ptr() as usize;
    let is_raster_pos = matches!(
        stage,
        ShaderStage::Vertex | ShaderStage::Geometry | ShaderStage::Domain | ShaderStage::Mesh
    );

    // Track brace-depth-aware `#pragma METAL fp math_mode(fast|safe)` across the whole TU
    // so block-scoped pragmas (like `pf_rcp` or `!dx.precise`) don't leak into outer scopes,
    // and skip inactive `#ifdef PF_DXBC_COMPAT` preprocessor branches emitted by native_dxbc.
    #[derive(Clone, Copy)]
    enum PpGuard {
        Compat(bool),
        Other,
    }
    let has_dxbc_compat = msl.contains("#define PF_DXBC_COMPAT");
    let mut pp_stack: Vec<PpGuard> = Vec::new();
    let mut mode_stack = vec![false];
    let mut leaked_helper: Option<&'static str> = None;
    let mut has_inf_lit = false;
    let mut has_nan_lit = false;
    let mut has_fast_nan_check = false;
    let mut has_discard = false;
    let mut has_deriv = false;

    for line in msl.lines() {
        let line_off = line.as_ptr() as usize - msl.as_ptr() as usize;
        let in_body = line_off >= body_offset;
        let t = line.trim();
        if t.starts_with("#ifdef")
            || t.starts_with("#ifndef")
            || t.starts_with("#if ")
            || t.starts_with("#if(")
        {
            if t == "#ifdef PF_DXBC_COMPAT" {
                pp_stack.push(PpGuard::Compat(has_dxbc_compat));
            } else if t == "#ifndef PF_DXBC_COMPAT" {
                pp_stack.push(PpGuard::Compat(!has_dxbc_compat));
            } else {
                pp_stack.push(PpGuard::Other);
            }
            continue;
        }
        if t.starts_with("#else") {
            if let Some(PpGuard::Compat(active)) = pp_stack.last_mut() {
                *active = !*active;
            }
            continue;
        }
        if t.starts_with("#endif") {
            pp_stack.pop();
            continue;
        }
        if pp_stack.iter().any(|g| matches!(g, PpGuard::Compat(false))) {
            continue;
        }
        let code = t.split("//").next().unwrap_or(t);
        let mut bytes = code.bytes().peekable();
        while bytes.peek() == Some(&b'}') {
            bytes.next();
            if mode_stack.len() > 1 {
                mode_stack.pop();
            }
        }
        if t.starts_with("#pragma") {
            if t.contains("math_mode(fast)") {
                *mode_stack.last_mut().unwrap() = true;
            } else if t.contains("math_mode(safe)") {
                *mode_stack.last_mut().unwrap() = false;
            }
        }
        let in_fast = *mode_stack.last().unwrap();
        if !in_body && in_fast && mode_stack.len() == 1 && leaked_helper.is_none() {
            leaked_helper = is_strict_helper_def(t);
        }
        if in_body {
            // Skip our own inline bit-exact Inf->qNaN sanitizer bit-mask expression,
            // without masking user literals passed into `pf_pos_f32(...)` on the same line.
            let is_sanitizer = t.contains("0x7fffffffu") && t.contains("0x7f800000u");
            if !is_sanitizer {
                if t.contains("0x7f800000u") || t.contains("0xff800000u") || t.contains("INFINITY") {
                    has_inf_lit = true;
                }
                if t.contains("0x7fc00000u") || t.contains("0x7ff80000") {
                    has_nan_lit = true;
                }
            }
            if in_fast && (t.contains("isnan(") || t.contains("isinf(")) && !t.starts_with("inline ") {
                has_fast_nan_check = true;
            }
            if t.contains("discard_fragment()") {
                has_discard = true;
            }
            if t.contains("dfdx(") || t.contains("dfdy(") {
                has_deriv = true;
            }
        }
        for b in bytes {
            match b {
                b'{' => mode_stack.push(*mode_stack.last().unwrap()),
                b'}' if mode_stack.len() > 1 => {
                    mode_stack.pop();
                }
                _ => {}
            }
        }
    }

    if let Some(helper) = leaked_helper {
        acc.record("preamble_fast_math_before_helpers", max_samples, || {
            format!("{label}: {helper}")
        });
    }

    if is_raster_pos && has_inf_lit {
        let sanitized = msl.contains("pf_pos_f32")
            || (msl.contains("0x7fffffffu") && msl.contains("0x7fc00000u"))
            || !msl.contains("[[position]]");
        if sanitized {
            acc.record("sv_position_inf_literal_sanitized", max_samples, || {
                label.to_string()
            });
        } else {
            acc.record("sv_position_inf_literal_unsanitized", max_samples, || {
                label.to_string()
            });
        }
    } else if is_raster_pos && has_nan_lit {
        acc.record("raster_nan_literal", max_samples, || label.to_string());
    }

    if has_fast_nan_check {
        acc.record("msl_isnan_isinf_in_body", max_samples, || {
            label.to_string()
        });
    }
    if stage == ShaderStage::Fragment && has_discard && has_deriv {
        acc.record("ps_discard_with_derivatives", max_samples, || {
            label.to_string()
        });
    }
    if stage == ShaderStage::Compute && has_tex3d_write {
        let lines: Vec<&str> = body.lines().collect();
        let has_write = lines.iter().any(|l| l.contains(".write("));
        let has_depth_check = body.contains("get_depth(");
        if has_write && !has_depth_check {
            acc.record("unguarded_uav_tex3d_write", max_samples, || {
                label.to_string()
            });
        }
    }
    let tgsm = estimate_tgsm_bytes(body);
    if tgsm > 32 * 1024 {
        acc.record("large_threadgroup_memory", max_samples, || {
            format!("{label}: ~{tgsm}B")
        });
    }
}

fn process_job(job: &ShaderJob, opts: &ShaderAuditOptions, acc: &mut WorkerAcc) {
    acc.total += 1;
    let ms = opts.max_samples;
    if !Container::is_container(&job.bytes) {
        acc.spirv_or_other += 1;
        return;
    }
    if !dxbc::verify_checksum(&job.bytes) {
        acc.record("invalid_dxbc_checksum", ms, || job.label.clone());
    }
    let c = match Container::parse(&job.bytes) {
        Ok(c) => c,
        Err(e) => {
            acc.parse_errors += 1;
            acc.record("dxbc_parse_error", ms, || format!("{}: {e}", job.label));
            return;
        }
    };

    // Check duplicate chunk fourCCs.
    let mut seen_chunks = HashSet::new();
    for part in &c.parts {
        if !seen_chunks.insert(part.fourcc) {
            let tag = String::from_utf8_lossy(&part.fourcc).into_owned();
            acc.record("duplicate_dxbc_chunk", ms, || format!("{}: {tag}", job.label));
            break;
        }
    }

    let is_sm45 = c.is_sm4_bytecode();
    if is_sm45 {
        acc.dxbc_sm45 += 1;
    } else {
        acc.dxil += 1;
    }

    let entry_name = job
        .entry_point
        .clone()
        .or_else(|| c.entry_point())
        .unwrap_or_default();
    let nice_label = if entry_name.is_empty() {
        job.label.clone()
    } else {
        format!("{} ({entry_name})", job.label)
    };

    let prog = c.program();
    if let Some(p) = prog {
        *acc.profiles.entry(p.profile()).or_insert(0) += 1;
        if p.major > 6 || (p.major == 6 && p.minor >= 7) {
            acc.record("shader_model_above_6_6", ms, || {
                format!("{nice_label} [{}]", p.profile())
            });
        }
        if is_sm45 {
            acc.record("legacy_fxc_sm45", ms, || {
                format!("{nice_label} [{}]", p.profile())
            });
        }
        if p.kind == ProgramKind::Node {
            acc.record("work_graph_node_shader", ms, || nice_label.clone());
        }
        if p.kind == ProgramKind::Pixel && !c.ps_has_only_target_outputs() {
            acc.record("ps_non_color_output", ms, || nice_label.clone());
        }
        if let Some(ref mopts) = job.options {
            let needs_inf_flag = matches!(
                p.kind,
                ProgramKind::Vertex
                    | ProgramKind::Geometry
                    | ProgramKind::Domain
                    | ProgramKind::Hull
                    | ProgramKind::Mesh
            );
            if needs_inf_flag && (mopts.compatibility_flags & compat::VERTEX_POSITION_INF_TO_NAN) == 0
            {
                acc.record("manifest_missing_inf_to_nan_flag", ms, || {
                    format!("{nice_label} [{}]", p.profile())
                });
            }
        }
    }

    // SFI0 feature flags (deduplicate mapped finding IDs so shaders setting
    // paired bits like ResourceDescriptorHeap + SamplerDescriptorHeap count once).
    let sfi = c.feature_flags();
    let mut saw_doubles_sfi = false;
    let mut seen_sfi_ids = HashSet::new();
    for name in dxbc::feature_names(sfi) {
        if let Some((id, _, _, _)) = sfi_spec(&name) {
            if id == "sfi_doubles" {
                saw_doubles_sfi = true;
            }
            if seen_sfi_ids.insert(id) {
                acc.record(id, ms, || nice_label.clone());
            }
        }
    }
    if !is_sm45 && !saw_doubles_sfi && dxil_metal::bitcode::needs_fp64_lowering(&job.bytes) {
        acc.record("bitcode_fp64_without_sfi", ms, || nice_label.clone());
    }

    // Expected wave lane count (Apple Silicon SIMD width is 32).
    if let Some((min_w, max_w)) = c.expected_wave_lane_count() {
        if (min_w != 0 && min_w != 32) || (max_w != 0 && max_w < 32) {
            acc.record("wave_size_not_32", ms, || {
                format!("{nice_label} (min={min_w}, max={max_w})")
            });
        }
    }

    // PSV0 resource bindings.
    let mut psv_has_tex3d_uav = false;
    if let Some(resources) = c.psv_resources().or_else(|| c.declared_resources()) {
        let mut unbounded = false;
        let mut tex_uav_count = 0usize;
        let mut has_tex3d = false;
        let mut has_tex2d_arr = false;
        let mut has_counter = false;
        for r in &resources {
            if r.upper_bound == u32::MAX {
                unbounded = true;
            }
            if (6..=9).contains(&r.res_type) {
                if r.res_type == 9 {
                    has_counter = true;
                }
                if r.is_texture() {
                    tex_uav_count += 1;
                    if r.kind == 4 {
                        has_tex3d = true;
                    } else if r.kind == 7 {
                        has_tex2d_arr = true;
                    }
                }
            }
        }
        psv_has_tex3d_uav = has_tex3d;
        if unbounded {
            acc.record("psv_unbounded_descriptor_array", ms, || nice_label.clone());
        }
        if has_counter {
            acc.record("psv_uav_counter", ms, || nice_label.clone());
        }
        if prog.is_some_and(|p| p.kind == ProgramKind::Compute) {
            if has_tex3d {
                acc.record("cs_rwtexture3d_uav", ms, || nice_label.clone());
            }
            if has_tex2d_arr {
                acc.record("cs_rwtexture2darray_uav", ms, || nice_label.clone());
            }
            if tex_uav_count >= 2 {
                acc.record("cs_multi_texture_uav", ms, || {
                    format!("{nice_label} ({tex_uav_count} texture UAVs)")
                });
            }
        }
    }

    if c.part(FOURCC_RTS0).is_some() {
        acc.record("embedded_root_signature", ms, || nice_label.clone());
    }

    // DXR library RDAT checks.
    if prog.is_some_and(|p| p.kind == ProgramKind::Library) {
        let funcs = c.library_functions();
        let mut seen_hit: HashMap<(String, ProgramKind), usize> = HashMap::new();
        for f in &funcs {
            if matches!(
                f.kind,
                ProgramKind::ClosestHit | ProgramKind::AnyHit | ProgramKind::Intersection
            ) {
                *seen_hit.entry((f.unmangled_name.clone(), f.kind)).or_insert(0) += 1;
            }
            if f.payload_size > 256 {
                acc.record("dxr_lib_large_payload", ms, || {
                    format!("{nice_label}::{} ({}B)", f.unmangled_name, f.payload_size)
                });
            }
        }
        for ((nm, kind), cnt) in seen_hit {
            if cnt > 1 {
                acc.record("dxr_lib_duplicate_hit_export", ms, || {
                    format!("{nice_label} {kind:?} '{nm}' x{cnt}")
                });
            }
        }
        if let Err(e) = c.library_global_root_signature() {
            acc.record("dxr_lib_bad_global_root", ms, || {
                format!("{nice_label}: {e}")
            });
        }
    }

    // Deep native translation pass (standalone CS/VS/PS).
    if !opts.deep {
        return;
    }
    let Some(p) = prog else { return };
    if !matches!(p.kind, ProgramKind::Compute | ProgramKind::Vertex | ProgramKind::Pixel) {
        return;
    }
    let Some(stage) = kind_to_stage(p.kind) else { return };

    let root_sig: Option<Arc<RootSignature>> = if let Some(ref rs_blob) = job.root_sig_blob {
        RootSignatureDesc::from_blob(rs_blob)
            .ok()
            .map(RootSignature::new_deferred)
    } else if let Some(rts0) = c.part(FOURCC_RTS0) {
        RootSignatureDesc::from_blob(rts0)
            .ok()
            .map(RootSignature::new_deferred)
    } else {
        synthetic_covering_root_sig(&job.bytes, sfi).map(RootSignature::new_deferred)
    };

    let mut copts = job.options.clone().unwrap_or_default();
    if job.options.is_none() {
        copts.ignore_embedded_root_signature = true;
        if stage == ShaderStage::Vertex {
            copts.compatibility_flags |= compat::VERTEX_POSITION_INF_TO_NAN;
            if !vertex_outputs_sv_position(&c) {
                // Bare VS without SV_Position feeds a hull/geometry emulation stage.
                copts.geometry_tessellation_emulation = true;
                copts.input_topology = Some(InputTopology::Triangle);
            }
        }
    }
    let mut req = CompileRequest::new(&job.bytes, root_sig.as_deref(), &copts).stage(stage);
    if let Some(ref ep) = job.entry_point {
        req.entry_point = Some(ep.as_str());
    }

    for &(profile, prof_tag) in opts.profile.profiles() {
        acc.deep_attempted += 1;
        let run_label = if opts.profile == AuditProfile::Both {
            format!("{nice_label} [{prof_tag}]")
        } else {
            nice_label.clone()
        };
        let is_compat = profile.is_compat();
        let translated_msl: Option<String> = if is_sm45 {
            match dxil_metal::native_dxbc::translate_with_profile(&req, is_compat, is_compat, false) {
                Ok(t) => {
                    acc.deep_ok += 1;
                    inspect_msl(acc, &run_label, stage, &t.msl, psv_has_tex3d_uav, ms);
                    Some(t.msl)
                }
                Err(e) => {
                    let msg = e.to_string();
                    if msg.contains("unsupported") {
                        acc.deep_unsupported += 1;
                    } else {
                        acc.deep_invalid += 1;
                    }
                    acc.native_errors
                        .entry(format!("[dxbc:{prof_tag}] {}", normalize_error(&msg)))
                        .or_default()
                        .record(ms, || run_label.clone());
                    None
                }
            }
        } else {
            match native_dxil::translate_with_profile(&req, profile, false) {
                Ok(t) => {
                    acc.deep_ok += 1;
                    if profile == NativeProfile::Strict || opts.profile == AuditProfile::Compat {
                        if t.uav_ordering.may_signal_without_device_fence
                            || t.uav_ordering.may_observe_without_device_fence
                        {
                            acc.record("uav_ordering_gap", ms, || nice_label.clone());
                        }
                        let mut has_rw_tex = false;
                        let mut has_tex3d_w = psv_has_tex3d_uav;
                        let mut has_coherent = false;
                        let mut has_tex_atomic = false;
                        let mut has_rov = false;
                        let mut has_nonuniform = false;
                        let mut has_f16_filter = false;
                        for a in &t.access {
                            let is_tex = a.kind.texture_component().is_some();
                            if a.class == DescriptorRangeType::Uav && is_tex && a.read && a.write {
                                has_rw_tex = true;
                            }
                            if a.class == DescriptorRangeType::Uav
                                && matches!(a.kind, ResourceKind::Texture3d { .. })
                                && a.write
                            {
                                has_tex3d_w = true;
                            }
                            if a.globally_coherent {
                                has_coherent = true;
                            }
                            if a.atomic && is_tex {
                                has_tex_atomic = true;
                            }
                            if a.raster_ordered {
                                has_rov = true;
                            }
                            if a.nonuniform {
                                has_nonuniform = true;
                            }
                            if a.float16_filter {
                                has_f16_filter = true;
                            }
                        }
                        if has_rw_tex {
                            acc.record("read_write_uav_texture", ms, || nice_label.clone());
                        }
                        if has_coherent {
                            acc.record("globally_coherent_uav", ms, || nice_label.clone());
                        }
                        if has_tex_atomic {
                            acc.record("texture_atomic_uav", ms, || nice_label.clone());
                        }
                        if has_rov {
                            acc.record("raster_ordered_uav", ms, || nice_label.clone());
                        }
                        if has_nonuniform {
                            acc.record("nonuniform_resource_index", ms, || nice_label.clone());
                        }
                        if has_f16_filter {
                            acc.record("float16_packed_filter", ms, || nice_label.clone());
                        }
                        for g in &t.group_refinements {
                            match g {
                                GroupRefinement::PaddedBarrier { .. } => {
                                    acc.record("group_padded_barrier", ms, || nice_label.clone());
                                    break;
                                }
                                GroupRefinement::SerializedStores { .. } => {
                                    acc.record("group_serialized_stores", ms, || nice_label.clone());
                                    break;
                                }
                                GroupRefinement::UnspecifiedSharedWord { .. } => {
                                    acc.record("group_unspecified_shared_word", ms, || nice_label.clone());
                                    break;
                                }
                            }
                        }
                        if t.fragment_gradients
                            .iter()
                            .any(|fg| (fg.masked && fg.temporary) || fg.unmarked_index)
                        {
                            acc.record("masked_or_unmarked_fragment_gradient", ms, || {
                                nice_label.clone()
                            });
                        }
                        if let StageInfo::Compute { threadgroup_size } = t.reflection.info {
                            let count = threadgroup_size[0]
                                .saturating_mul(threadgroup_size[1])
                                .saturating_mul(threadgroup_size[2]);
                            if count > 1024 {
                                acc.record("threadgroup_exceeds_1024", ms, || {
                                    format!("{nice_label} ({threadgroup_size:?} = {count})")
                                });
                            } else if count > 0 && count % 32 != 0 {
                                acc.record("threadgroup_not_multiple_of_32", ms, || {
                                    format!("{nice_label} ({threadgroup_size:?} = {count})")
                                });
                            }
                        }
                        inspect_msl(acc, &run_label, stage, &t.msl, has_tex3d_w, ms);
                    } else {
                        let has_tex3d_w = psv_has_tex3d_uav
                            || t.access.iter().any(|a| {
                                a.class == DescriptorRangeType::Uav
                                    && matches!(a.kind, ResourceKind::Texture3d { .. })
                                    && a.write
                            });
                        inspect_msl(acc, &run_label, stage, &t.msl, has_tex3d_w, ms);
                    }
                    Some(t.msl)
                }
                Err(e) => {
                    if e.is_unsupported() {
                        acc.deep_unsupported += 1;
                    } else {
                        acc.deep_invalid += 1;
                    }
                    acc.native_errors
                        .entry(format!("[dxil:{prof_tag}] {}", normalize_error(&e.to_string())))
                        .or_default()
                        .record(ms, || run_label.clone());
                    None
                }
            }
        };

        #[cfg(target_os = "macos")]
        if opts.compile_msl {
            if let Some(ref msl) = translated_msl {
                match d3d12_metal::metal::cubin::compile_msl(msl, &run_label) {
                    Ok(_) => acc.msl_compiled_ok += 1,
                    Err(e) => {
                        acc.msl_compiled_fail += 1;
                        acc.msl_errors
                            .entry(format!("[{prof_tag}] {}", normalize_error(&e)))
                            .or_default()
                            .record(ms, || run_label.clone());
                    }
                }
            }
        }
        #[cfg(not(target_os = "macos"))]
        let _ = translated_msl;
    }
}

fn vertex_outputs_sv_position(c: &Container<'_>) -> bool {
    read_signature(c, SignatureKind::Output).map_or(true, |params| {
        params.iter().any(|p| {
            p.system_value_type == 1 || p.semantic_name.eq_ignore_ascii_case("SV_Position")
        })
    })
}

/// Build a synthetic covering root signature for bare shaders (no manifest or
/// embedded `RTS0`): mirrors SM 6.6 direct-heap `SFI0` bits and splits any
/// unbounded range shared with bounded ranges into its own offset-0 descriptor
/// table so `0..=UINT_MAX` selections do not overflow table slot offsets.
fn synthetic_covering_root_sig(bytes: &[u8], sfi: u64) -> Option<RootSignatureDesc> {
    let mut heap_flags = 0u32;
    for name in dxbc::feature_names(sfi) {
        if name == "ResourceDescriptorHeapIndexing" {
            heap_flags |= rs_flags::CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED;
        } else if name == "SamplerDescriptorHeapIndexing" {
            heap_flags |= rs_flags::SAMPLER_HEAP_DIRECTLY_INDEXED;
        }
    }
    let mut desc = match RootSignatureDesc::covering_dxil(bytes) {
        Some(d) => d,
        None if heap_flags != 0 => RootSignatureDesc {
            version: RootSignatureVersion::V1_1,
            parameters: Vec::new(),
            static_samplers: Vec::new(),
            flags: 0,
        },
        None => return None,
    };
    desc.flags |= heap_flags;
    isolate_unbounded_ranges(&mut desc);
    Some(desc)
}

fn isolate_unbounded_ranges(desc: &mut RootSignatureDesc) {
    let mut extra = Vec::new();
    for param in &mut desc.parameters {
        if let RootParameterKind::DescriptorTable(ranges) = &mut param.kind {
            let has_bounded = ranges
                .iter()
                .any(|r| r.num_descriptors != rs_flags::UNBOUNDED);
            let has_unbounded = ranges
                .iter()
                .any(|r| r.num_descriptors == rs_flags::UNBOUNDED);
            if has_bounded && has_unbounded {
                let mut keep = Vec::with_capacity(ranges.len());
                for mut r in ranges.drain(..) {
                    if r.num_descriptors == rs_flags::UNBOUNDED {
                        r.offset_in_descriptors_from_table_start = 0;
                        extra.push(RootParameter {
                            kind: RootParameterKind::DescriptorTable(vec![r]),
                            visibility: param.visibility,
                        });
                    } else {
                        keep.push(r);
                    }
                }
                *ranges = keep;
            }
        }
    }
    desc.parameters.extend(extra);
}

fn load_manifest_jobs(
    dir: &Path,
    opts: &ShaderAuditOptions,
    jobs: &mut Vec<ShaderJob>,
    manifest_buckets: &mut BTreeMap<String, Bucket>,
) -> Result<()> {
    if Manifest::load_strict(dir).is_err() {
        manifest_buckets
            .entry("shader_manifest_torn_tail".into())
            .or_default()
            .record(opts.max_samples, || dir.display().to_string());
    }
    let manifest =
        Manifest::load(dir).with_context(|| format!("load shader manifest {}", dir.display()))?;
    let mut rs_cache: HashMap<u128, Option<Vec<u8>>> = HashMap::new();
    let mut seen_key = HashSet::with_capacity(manifest.entries.len());
    for e in &manifest.entries {
        if !seen_key.insert(e.key) || e.kind != ManifestKind::Direct3D {
            continue;
        }
        let bytes = match manifest.input(e) {
            Ok(b) => b,
            Err(err) => {
                manifest_buckets
                    .entry("shader_manifest_missing_or_corrupt_blob".into())
                    .or_default()
                    .record(opts.max_samples, || {
                        format!("{:032x}: {err}", e.dxil_hash)
                    });
                continue;
            }
        };
        let rs_blob = if let Some(rh) = e.root_signature {
            rs_cache
                .entry(rh)
                .or_insert_with(|| match manifest.root_signature_blob(rh) {
                    Ok(b) => Some(b),
                    Err(err) => {
                        manifest_buckets
                            .entry("shader_manifest_missing_or_corrupt_rs".into())
                            .or_default()
                            .record(opts.max_samples, || format!("{rh:032x}: {err}"));
                        None
                    }
                })
                .clone()
        } else {
            None
        };
        jobs.push(ShaderJob {
            label: format!("{:032x}", e.dxil_hash),
            bytes,
            root_sig_blob: rs_blob,
            options: Some(e.options.clone()),
            entry_point: e.entry_point.clone(),
        });
    }
    Ok(())
}

fn collect_jobs(
    targets: &[PathBuf],
    opts: &ShaderAuditOptions,
    manifest_buckets: &mut BTreeMap<String, Bucket>,
) -> Result<(Vec<ShaderJob>, usize)> {
    let mut jobs = Vec::new();
    let mut manifests_loaded = 0usize;
    let mut seen_files = HashSet::new();

    for t in targets {
        if t.is_dir() && t.join("records.aw2m").is_file() {
            load_manifest_jobs(t, opts, &mut jobs, manifest_buckets)?;
            manifests_loaded += 1;
        } else if t.is_file() && t.file_name().and_then(|n| n.to_str()) == Some("records.aw2m") {
            if let Some(p) = t.parent() {
                load_manifest_jobs(p, opts, &mut jobs, manifest_buckets)?;
                manifests_loaded += 1;
            }
        } else if t.is_file() {
            push_file_jobs(t, opts, &mut jobs, &mut seen_files)?;
        } else if t.is_dir() {
            let mut stack = vec![t.clone()];
            while let Some(dir) = stack.pop() {
                if dir.join("records.aw2m").is_file() {
                    load_manifest_jobs(&dir, opts, &mut jobs, manifest_buckets)?;
                    manifests_loaded += 1;
                    continue;
                }
                let Ok(rd) = std::fs::read_dir(&dir) else {
                    continue;
                };
                for entry in rd.flatten() {
                    let p = entry.path();
                    if p.is_dir() {
                        stack.push(p);
                    } else if p.is_file() {
                        let _ = push_file_jobs(&p, opts, &mut jobs, &mut seen_files);
                    }
                }
            }
        } else {
            anyhow::bail!("path does not exist: {}", t.display());
        }
    }
    jobs.sort_by(|a, b| a.label.cmp(&b.label));
    Ok((jobs, manifests_loaded))
}

fn push_file_jobs(
    path: &Path,
    opts: &ShaderAuditOptions,
    jobs: &mut Vec<ShaderJob>,
    seen: &mut HashSet<PathBuf>,
) -> Result<()> {
    if !seen.insert(path.to_path_buf()) {
        return Ok(());
    }
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    let fname = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default()
        .to_string();
    if matches!(ext.as_str(), "dxil" | "dxbc" | "cso") {
        let bytes = std::fs::read(path).with_context(|| format!("read {}", path.display()))?;
        jobs.push(ShaderJob {
            label: fname,
            bytes,
            root_sig_blob: None,
            options: None,
            entry_point: None,
        });
    } else if opts.embedded && matches!(ext.as_str(), "exe" | "dll") {
        let bytes = std::fs::read(path).with_context(|| format!("read {}", path.display()))?;
        for emb in dxil_metal::pe::extract_pe_shaders(fname.clone(), &bytes) {
            jobs.push(ShaderJob {
                label: format!("{fname}@{:#x}", emb.file_offset),
                bytes: emb.dxbc_bytes,
                root_sig_blob: None,
                options: None,
                entry_point: None,
            });
        }
    }
    Ok(())
}

pub fn audit_shaders(targets: &[PathBuf], opts: &ShaderAuditOptions) -> Result<AuditReport> {
    let mut manifest_buckets: BTreeMap<String, Bucket> = BTreeMap::new();
    let (jobs, manifests_loaded) = collect_jobs(targets, opts, &mut manifest_buckets)?;
    let mut report = AuditReport::default();

    let workers = if opts.jobs > 0 {
        opts.jobs
    } else {
        std::thread::available_parallelism()
            .map(|n| n.get().clamp(1, 8))
            .unwrap_or(1)
    }
    .min(jobs.len().max(1));

    let next = AtomicUsize::new(0);
    let partials: Vec<WorkerAcc> = std::thread::scope(|s| {
        let handles: Vec<_> = (0..workers)
            .map(|_| {
                let next = &next;
                let jobs = &jobs;
                s.spawn(move || {
                    let mut acc = WorkerAcc::default();
                    loop {
                        let i = next.fetch_add(1, Ordering::Relaxed);
                        if i >= jobs.len() {
                            break;
                        }
                        process_job(&jobs[i], opts, &mut acc);
                    }
                    acc
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });

    let mut total = WorkerAcc::default();
    for p in partials {
        total.merge(p, opts.max_samples);
    }
    for (k, b) in manifest_buckets {
        total
            .buckets
            .entry(k)
            .or_default()
            .merge(b, opts.max_samples);
    }

    let mut metrics = BTreeMap::new();
    metrics.insert(
        "manifests".into(),
        JsonValue::UInt(manifests_loaded as u64),
    );
    metrics.insert("total".into(), JsonValue::UInt(total.total));
    metrics.insert("dxil".into(), JsonValue::UInt(total.dxil));
    metrics.insert("dxbc_sm45".into(), JsonValue::UInt(total.dxbc_sm45));
    metrics.insert("parse_errors".into(), JsonValue::UInt(total.parse_errors));
    metrics.insert("deep".into(), JsonValue::Bool(opts.deep));
    if opts.deep {
        metrics.insert(
            "deep_attempted".into(),
            JsonValue::UInt(total.deep_attempted),
        );
        metrics.insert("deep_ok".into(), JsonValue::UInt(total.deep_ok));
        metrics.insert(
            "deep_unsupported".into(),
            JsonValue::UInt(total.deep_unsupported),
        );
        metrics.insert("deep_invalid".into(), JsonValue::UInt(total.deep_invalid));
    }
    if opts.compile_msl {
        metrics.insert(
            "msl_compiled_ok".into(),
            JsonValue::UInt(total.msl_compiled_ok),
        );
        metrics.insert(
            "msl_compiled_fail".into(),
            JsonValue::UInt(total.msl_compiled_fail),
        );
    }
    metrics.insert(
        "profiles".into(),
        JsonValue::Object(
            total
                .profiles
                .iter()
                .map(|(k, &v)| (k.clone(), JsonValue::UInt(v)))
                .collect(),
        ),
    );

    let deep_part = if opts.deep {
        format!(
            " | native CS/VS/PS: {}/{} ok ({} unsupported, {} invalid)",
            total.deep_ok, total.deep_attempted, total.deep_unsupported, total.deep_invalid
        )
    } else {
        " | header-only (pass --deep for native translation, Inf/NaN, and RWTexture3D checks)".into()
    };
    let msl_part = if opts.compile_msl {
        format!(
            " | MSL compile: {}/{} ok",
            total.msl_compiled_ok,
            total.msl_compiled_ok + total.msl_compiled_fail
        )
    } else {
        String::new()
    };
    report.sections.push(SectionSummary {
        name: "shader-audit",
        headline: format!(
            "{} shader(s) ({} DXIL, {} SM4/5 FXC, {} parse errors, {} manifest(s)){deep_part}{msl_part}",
            total.total, total.dxil, total.dxbc_sm45, total.parse_errors, manifests_loaded,
        ),
        metrics,
    });
    if !total.profiles.is_empty() {
        let prof_str = total
            .profiles
            .iter()
            .map(|(k, v)| format!("{k}:{v}"))
            .collect::<Vec<_>>()
            .join(", ");
        report.notes.push(format!("profiles: {prof_str}"));
    }
    #[cfg(not(target_os = "macos"))]
    if opts.compile_msl {
        report
            .notes
            .push("--compile-msl skipped (requires macOS Metal device)".into());
    }

    let specs: &[(&str, Severity, &str, bool, &str, Option<&str>)] = &[
        (
            "preamble_fast_math_before_helpers",
            Severity::Error,
            "File-scope math_mode(fast) precedes strict preamble helper",
            false,
            "Emitted MSL enabled `#pragma METAL fp math_mode(fast)` before a strict fallback helper (PFRayQuery / typed buffer / packed filter / binary64 / pf_ufloat)",
            None,
        ),
        (
            "sv_position_inf_literal_unsanitized",
            Severity::Error,
            "Unsanitized ±Inf literal in raster shader",
            false,
            "Emitted raster MSL contains literal ±Inf and writes [[position]] without pf_pos_f32* sanitization (can stretch clipped triangles across screen on Apple AGX)",
            None,
        ),
        (
            "shader_manifest_missing_or_corrupt_blob",
            Severity::Error,
            "Missing or corrupt DXIL blob in manifest",
            false,
            "records.aw2m references a DXIL blob that is missing or failed XXH128 verification",
            None,
        ),
        (
            "shader_manifest_missing_or_corrupt_rs",
            Severity::Error,
            "Missing or corrupt RTS0 root signature in manifest",
            false,
            "records.aw2m references a root signature blob that is missing or failed hash verification",
            None,
        ),
        (
            "dxbc_parse_error",
            Severity::Error,
            "Malformed DXBC container",
            false,
            "Container header or chunk table failed parsing",
            None,
        ),
        (
            "dxr_lib_bad_global_root",
            Severity::Error,
            "Invalid DXR library global root signature",
            false,
            "RDAT subobject table or embedded GlobalRootSignature is malformed",
            None,
        ),
        (
            "threadgroup_exceeds_1024",
            Severity::Error,
            "Compute threadgroup size exceeds 1024 threads",
            false,
            "Metal limits maxTotalThreadsPerThreadgroup to 1024",
            None,
        ),
        (
            "invalid_dxbc_checksum",
            Severity::Warn,
            "DXBC MD5 checksum mismatch",
            false,
            "Container digest does not match contents (common in patched/synthetic blobs)",
            None,
        ),
        (
            "duplicate_dxbc_chunk",
            Severity::Warn,
            "Duplicate FOURCC chunk in DXBC container",
            false,
            "Container repeats a chunk identifier",
            None,
        ),
        (
            "shader_manifest_torn_tail",
            Severity::Warn,
            "Torn records.aw2m manifest tail",
            false,
            "Manifest ended mid-record; valid prefix was recovered",
            None,
        ),
        (
            "shader_model_above_6_6",
            Severity::Warn,
            "Shader model >= 6.7",
            false,
            "Exceeds the default HighestShaderModel 6.6 cap (relies on bitcode lowering if SM 6.8/6.9)",
            None,
        ),
        (
            "work_graph_node_shader",
            Severity::Warn,
            "Work-graph Node shader",
            false,
            "D3D12 Work Graphs node shaders are not yet supported",
            None,
        ),
        (
            "wave_size_not_32",
            Severity::Warn,
            "Non-32 expected wave lane count",
            false,
            "Shader declares a wave size requirement different from Apple Silicon's 32-lane SIMD group",
            None,
        ),
        (
            "uav_ordering_gap",
            Severity::Warn,
            "Coherent UAV store/load lacks device fence before/after atomic",
            true,
            "native_dxil detected a source ordering gap (strengthened in emitted Metal fences, verify on MSC path)",
            None,
        ),
        (
            "unguarded_uav_tex3d_write",
            Severity::Warn,
            "Potentially unguarded RWTexture3D.write() (heuristic)",
            false,
            "Compute shader writes a RWTexture3D without a `get_depth()` check in emitted MSL; verify slice bounds and intra-encoder UAV barriers",
            Some("Run with `PORT_DIAG_HAZARD_AUDIT=<frame>` to confirm consecutive RWTexture3D dispatches have intervening barriers."),
        ),
        (
            "large_threadgroup_memory",
            Severity::Warn,
            "Static threadgroup memory exceeds 32 KiB",
            false,
            "Apple Silicon GPUs cap threadgroup memory at 32 KiB per threadgroup",
            None,
        ),
        (
            "dxr_lib_duplicate_hit_export",
            Severity::Warn,
            "Duplicate unmangled hit-stage export inside one DXR library",
            false,
            "Multiple hit-stage functions share an unmangled export name",
            None,
        ),
        (
            "bitcode_fp64_without_sfi",
            Severity::Warn,
            "FP64 instructions detected without SFI0 Doubles flag",
            true,
            "bitcode::needs_fp64_lowering returned true even though SFI0 omitted Doubles",
            None,
        ),
        (
            "manifest_missing_inf_to_nan_flag",
            Severity::Info,
            "Recorded raster manifest entry lacks VERTEX_POSITION_INF_TO_NAN",
            false,
            "Older records.aw2m entry was captured before VERTEX_POSITION_INF_TO_NAN was enabled on raster/tessellation stages (fresh runs use updated keys)",
            None,
        ),
        (
            "sv_position_inf_literal_sanitized",
            Severity::Info,
            "±Inf literal in raster shader (sanitized to qNaN)",
            true,
            "Shader contains literal ±Inf (e.g. strand/ribbon culling) and is protected by pf_pos_f32* ±Inf->qNaN sanitization",
            None,
        ),
        (
            "raster_nan_literal",
            Severity::Info,
            "Explicit NaN literal in raster shader",
            true,
            "Shader contains explicit qNaN literal (0x7fc00000u) — Apple AGX discards NaN triangles directly",
            None,
        ),
        (
            "read_write_uav_texture",
            Severity::Info,
            "In-place read_write UAV texture",
            false,
            "Shader both reads and writes the same UAV texture binding (requires read_write Metal texture usage and proper UAV barriers)",
            None,
        ),
        (
            "globally_coherent_uav",
            Severity::Info,
            "globallycoherent UAV binding",
            true,
            "Shader uses device-coherent UAV memory (lowered to coherent(device) in native_dxil)",
            None,
        ),
        (
            "texture_atomic_uav",
            Severity::Info,
            "Atomic operations on UAV texture",
            false,
            "Underlying MTLTexture requires MTLTextureUsage::ShaderAtomic (watch typeless R32_TYPELESS resources)",
            None,
        ),
        (
            "raster_ordered_uav",
            Severity::Info,
            "Raster-order UAV binding",
            false,
            "Requires raster-order fragment pipeline and typed argument-buffer routing",
            None,
        ),
        (
            "cs_rwtexture3d_uav",
            Severity::Info,
            "Compute shader writes/binds RWTexture3D",
            false,
            "3D UAV compute stage (common in volumetric fog/lighting; sensitive to missing D3D12 UAV barriers on concurrent Metal 4 encoders)",
            Some("If 3D-volume/fog tiles flicker, run `PORT_DIAG_HAZARD_AUDIT=<frame>` and consider `PORT_CS_IMPLICIT_UAV_BARRIER = true`."),
        ),
        (
            "cs_rwtexture2darray_uav",
            Severity::Info,
            "Compute shader binds RWTexture2DArray",
            false,
            "2D-array UAV compute stage (watch ArraySize == u32::MAX sentinel views)",
            None,
        ),
        (
            "cs_multi_texture_uav",
            Severity::Info,
            "Compute shader binds >= 2 texture UAVs",
            false,
            "Multi-texture-UAV compute pass (e.g. copy/downsample/mipmap chains; check intra-encoder UAV barrier coverage)",
            None,
        ),
        (
            "psv_unbounded_descriptor_array",
            Severity::Info,
            "Unbounded descriptor array",
            false,
            "Shader declares an unbounded register range (forces conservative barrier tracking when exact handle-kind narrowing is off)",
            None,
        ),
        (
            "psv_uav_counter",
            Severity::Info,
            "StructuredBuffer UAV with atomic counter",
            false,
            "Note: 256-byte stride counter UAVs may encode NVAPI shader extensions",
            None,
        ),
        (
            "ps_non_color_output",
            Severity::Info,
            "Pixel shader exports depth, stencil, or coverage",
            false,
            "Outputs SV_Depth*/SV_StencilRef/SV_Coverage (cannot take color-only fast paths)",
            None,
        ),
        (
            "group_padded_barrier",
            Severity::Info,
            "native_dxil padded potentially non-uniform group barrier",
            true,
            "Source had a barrier where early-return lanes might diverge",
            None,
        ),
        (
            "group_serialized_stores",
            Severity::Info,
            "native_dxil serialized colliding threadgroup stores",
            true,
            "Plain shared-memory stores that may coincide were promoted to atomic word stores",
            None,
        ),
        (
            "group_unspecified_shared_word",
            Severity::Info,
            "native_dxil zero-initialized unspecified shared-memory word",
            true,
            "Source read a shared word without a proved prior write",
            None,
        ),
        (
            "masked_or_unmarked_fragment_gradient",
            Severity::Info,
            "Quad-wide gradient with masked temporary or unmarked index",
            false,
            "Fragment derivative/sample runs across a potentially divergent branch or non-nonuniform index",
            None,
        ),
        (
            "nonuniform_resource_index",
            Severity::Info,
            "NonUniformResourceIndex access",
            false,
            "Lane-varying descriptor index (requires nonuniform/waterfall handling)",
            None,
        ),
        (
            "float16_packed_filter",
            Severity::Info,
            "Float16 packed texture filter metadata",
            false,
            "Texture access relies on packed/half-float software-filter metadata contract",
            None,
        ),
        (
            "msl_isnan_isinf_in_body",
            Severity::Info,
            "isnan()/isinf() call inside fast-math shader body",
            false,
            "Emitted under `#pragma METAL fp math_mode(fast)` (without an enclosing safe-math scope); verify IEEE behavior on target Metal compiler",
            None,
        ),
        (
            "ps_discard_with_derivatives",
            Severity::Info,
            "Pixel shader combines discard_fragment() with dfdx/dfdy",
            false,
            "Verify helper-lane demote semantics so derivatives remain valid across quads",
            None,
        ),
        (
            "threadgroup_not_multiple_of_32",
            Severity::Info,
            "Compute threadgroup size not a multiple of 32",
            false,
            "Partial SIMD group on Apple Silicon (minor occupancy impact)",
            None,
        ),
        (
            "legacy_fxc_sm45",
            Severity::Info,
            "Legacy FXC SM 4/5 bytecode",
            false,
            "Handled by NativeDxbc (or optional DXILConv in reference mode)",
            None,
        ),
        (
            "embedded_root_signature",
            Severity::Info,
            "Embedded RTS0 root signature",
            false,
            "Container embeds an inline root signature chunk",
            None,
        ),
    ];

    for &(id, severity, title, mitigated, detail, hint) in specs {
        if let Some(b) = total.buckets.remove(id) {
            report.findings.push(Finding {
                id: id.into(),
                severity,
                category: "shader",
                title: title.into(),
                count: b.count,
                mitigated,
                detail: detail.into(),
                samples: b.samples,
                hint: hint.map(str::to_string),
            });
        }
    }

    // Emit SFI0 feature-flag findings.
    let mut sfi_seen = HashSet::new();
    for &fname in dxbc::FEATURE_NAMES {
        if let Some((id, severity, detail, hint)) = sfi_spec(fname) {
            if sfi_seen.insert(id) {
                if let Some(b) = total.buckets.remove(id) {
                    report.findings.push(Finding {
                        id: id.into(),
                        severity,
                        category: "shader",
                        title: format!("SFI0 feature: {fname}"),
                        count: b.count,
                        mitigated: false,
                        detail: detail.into(),
                        samples: b.samples,
                        hint: hint.map(str::to_string),
                    });
                }
            }
        }
    }

    // Native translation burn-down list (grouped by normalized error).
    if !total.native_errors.is_empty() {
        let mut ranked: Vec<(String, Bucket)> = total.native_errors.into_iter().collect();
        ranked.sort_by(|a, b| b.1.count.cmp(&a.1.count).then_with(|| a.0.cmp(&b.0)));
        let sum: u64 = ranked.iter().map(|(_, b)| b.count).sum();
        let samples = ranked
            .iter()
            .take(opts.max_samples.max(12))
            .map(|(reason, b)| {
                let ex = b.samples.first().map(String::as_str).unwrap_or("");
                format!("x{}: {reason} (e.g. {ex})", b.count)
            })
            .collect();
        report.findings.push(Finding {
            id: "native_translation_gap".into(),
            severity: Severity::Warn,
            category: "shader",
            title: "Native compiler unsupported/invalid shaders (MSC retirement burn-down)".into(),
            count: sum,
            mitigated: false,
            detail: format!(
                "{sum}/{} standalone CS/VS/PS failed native translation ({} unique reason(s))",
                total.deep_attempted,
                ranked.len()
            ),
            samples,
            hint: None,
        });
    }

    if !total.msl_errors.is_empty() {
        let mut ranked: Vec<(String, Bucket)> = total.msl_errors.into_iter().collect();
        ranked.sort_by(|a, b| b.1.count.cmp(&a.1.count).then_with(|| a.0.cmp(&b.0)));
        let sum: u64 = ranked.iter().map(|(_, b)| b.count).sum();
        let samples = ranked
            .iter()
            .take(opts.max_samples.max(12))
            .map(|(reason, b)| {
                let ex = b.samples.first().map(String::as_str).unwrap_or("");
                format!("x{}: {reason} (e.g. {ex})", b.count)
            })
            .collect();
        report.findings.push(Finding {
            id: "msl_runtime_compile_failure".into(),
            severity: Severity::Error,
            category: "shader",
            title: "Translated MSL failed Metal runtime compilation".into(),
            count: sum,
            mitigated: false,
            detail: format!(
                "{sum} translated shader(s) failed MTLDevice::newLibraryWithSource ({} unique reason(s))",
                ranked.len()
            ),
            samples,
            hint: None,
        });
    }

    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_dxbc(kind: u16, major: u8, minor: u8, sfi0: u64, wave_min: u32, bad_sum: bool) -> Vec<u8> {
        let mut dxil = vec![0u8; 24];
        let pv = ((kind as u32) << 16) | ((major as u32) << 4) | (minor as u32);
        dxil[0..4].copy_from_slice(&pv.to_le_bytes());
        dxil[8..12].copy_from_slice(b"DXIL");
        let sfi = sfi0.to_le_bytes();
        let mut psv = vec![0u8; 56];
        psv[0..4].copy_from_slice(&48u32.to_le_bytes());
        psv[20..24].copy_from_slice(&wave_min.to_le_bytes());
        psv[24..28].copy_from_slice(&wave_min.to_le_bytes());
        let mut raw = dxbc::build_container(&[
            (dxbc::FOURCC_DXIL, &dxil),
            (dxbc::FOURCC_SFI0, &sfi),
            (dxbc::FOURCC_PSV0, &psv),
        ]);
        if bad_sum {
            raw[4] ^= 0xff;
        }
        raw
    }

    #[test]
    fn flags_sfi0_wave64_sm68_and_bad_checksum() {
        let dir = crate::bundle_common::TempDirGuard::create_private("port-gpu-shaders").unwrap();
        // bit 0 = Doubles, bit 12 = ROVs
        let p = dir.path().join("test.dxil");
        std::fs::write(&p, make_dxbc(5, 6, 8, (1 << 0) | (1 << 12), 64, true)).unwrap();
        let rep = audit_shaders(&[p], &ShaderAuditOptions::default()).unwrap();
        let has = |id: &str| rep.findings.iter().any(|f| f.id == id);
        assert!(has("invalid_dxbc_checksum"));
        assert!(has("shader_model_above_6_6"));
        assert!(has("wave_size_not_32"));
        assert!(has("sfi_doubles"));
        assert!(has("sfi_rovs"));
    }

    #[test]
    fn msl_inspector_distinguishes_sanitized_and_unsanitized_inf() {
        let mut acc = WorkerAcc::default();
        let sanitized = "inline float pf_pos_f32(uint u) { return as_type<float>((u & 0x7fffffffu) == 0x7f800000u ? 0x7fc00000u : u); }\n\
                         vertex Out vs() { Out o; float x = as_type<float>(0x7f800000u); o.pos = pf_pos_f32(as_type<uint>(x)); return o; }";
        inspect_msl(&mut acc, "san", ShaderStage::Vertex, sanitized, false, 8);
        assert!(acc.buckets.contains_key("sv_position_inf_literal_sanitized"));
        assert!(!acc.buckets.contains_key("sv_position_inf_literal_unsanitized"));

        let clean = "inline float pf_pos_f32(uint u) { return as_type<float>((u & 0x7fffffffu) == 0x7f800000u ? 0x7fc00000u : u); }\n\
                     vertex Out vs() { Out o; o.pos = float4(1.0); return o; }";
        let mut acc2 = WorkerAcc::default();
        inspect_msl(&mut acc2, "clean", ShaderStage::Vertex, clean, false, 8);
        assert!(!acc2.buckets.contains_key("sv_position_inf_literal_sanitized"));
        assert!(!acc2.buckets.contains_key("sv_position_inf_literal_unsanitized"));

        let unsan = "struct Out { float4 pos [[position]]; };\n\
                     vertex Out vs() { Out o; o.pos = as_type<float>(0x7f800000u); return o; }";
        let mut acc3 = WorkerAcc::default();
        inspect_msl(&mut acc3, "unsan", ShaderStage::Vertex, unsan, false, 8);
        assert!(acc3.buckets.contains_key("sv_position_inf_literal_unsanitized"));

        let leaked = "#pragma METAL fp math_mode(fast)\nstruct PFRayQuery {};\nkernel void k() {}";
        let mut acc4 = WorkerAcc::default();
        inspect_msl(&mut acc4, "leak", ShaderStage::Compute, leaked, false, 8);
        assert!(acc4.buckets.contains_key("preamble_fast_math_before_helpers"));

        let guarded = "#pragma METAL fp math_mode(safe)\nstruct PFRayQuery {};\n\
                       static inline float pf_rcp(float y) {\n#pragma METAL fp math_mode(fast)\nreturn 1.0f / y;\n}\n\
                       inline uint pf_ftou(float x) { return uint(x); }\n\
                       #pragma METAL fp math_mode(fast)\nkernel void k() { bool b = isnan(1.0f); }";
        let mut acc5 = WorkerAcc::default();
        inspect_msl(&mut acc5, "ok", ShaderStage::Compute, guarded, false, 8);
        assert!(!acc5.buckets.contains_key("preamble_fast_math_before_helpers"));
        assert!(acc5.buckets.contains_key("msl_isnan_isinf_in_body"));

        let dxbc_strict = "#ifdef PF_DXBC_COMPAT\n#pragma METAL fp math_mode(fast)\ninline uint4 pf_ftou(float4 x) { return uint4(x); }\n#else\ninline uint4 pf_ftou(float4 x) { return uint4(isnan(x)); }\n#endif\nkernel void k() { bool b = isnan(1.0f); }";
        let mut acc6 = WorkerAcc::default();
        inspect_msl(&mut acc6, "dxbc_s", ShaderStage::Compute, dxbc_strict, false, 8);
        assert!(!acc6.buckets.contains_key("preamble_fast_math_before_helpers"));
        assert!(!acc6.buckets.contains_key("msl_isnan_isinf_in_body"));

        let dxbc_compat = "#define PF_DXBC_COMPAT 1\n#ifdef PF_DXBC_COMPAT\n#pragma METAL fp math_mode(fast)\ninline uint4 pf_ftou(float4 x) { return uint4(x); }\n#endif\n#ifdef PF_DXBC_COMPAT\n#pragma METAL fp math_mode(safe)\n#endif\ninline uint pf_ufloat(float f, uint m) { return uint(isnan(f)); }\n#ifdef PF_DXBC_COMPAT\n#pragma METAL fp math_mode(fast)\n#endif\nkernel void k() { bool b = isnan(1.0f); }";
        let mut acc7 = WorkerAcc::default();
        inspect_msl(&mut acc7, "dxbc_c", ShaderStage::Compute, dxbc_compat, false, 8);
        assert!(!acc7.buckets.contains_key("preamble_fast_math_before_helpers"));
        assert!(acc7.buckets.contains_key("msl_isnan_isinf_in_body"));
    }

    #[test]
    fn synthetic_root_sig_sets_sm66_heap_flags_and_isolates_unbounded_ranges() {
        let sfi_bit = |target: &str| {
            1u64 << dxbc::FEATURE_NAMES
                .iter()
                .position(|&n| n == target)
                .unwrap_or_else(|| panic!("missing SFI0 entry {target}"))
        };
        let sfi = sfi_bit("ResourceDescriptorHeapIndexing")
            | sfi_bit("SamplerDescriptorHeapIndexing");
        let raw = make_dxbc(5, 6, 6, sfi, 0, false);
        let desc = synthetic_covering_root_sig(&raw, sfi).expect("synthetic SM 6.6 RS");
        assert_ne!(desc.flags & rs_flags::CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED, 0);
        assert_ne!(desc.flags & rs_flags::SAMPLER_HEAP_DIRECTLY_INDEXED, 0);

        let mut combined = RootSignatureDesc::covering_bindings([
            (DescriptorRangeType::Srv, 0, 0, 4),
            (DescriptorRangeType::Srv, 1, 0, rs_flags::UNBOUNDED),
        ]);
        isolate_unbounded_ranges(&mut combined);
        assert_eq!(combined.parameters.len(), 2);
        let unbounded_tables = combined
            .parameters
            .iter()
            .filter_map(|p| match &p.kind {
                RootParameterKind::DescriptorTable(rs)
                    if rs.len() == 1
                        && rs[0].num_descriptors == rs_flags::UNBOUNDED
                        && rs[0].offset_in_descriptors_from_table_start == 0 =>
                {
                    Some(())
                }
                _ => None,
            })
            .count();
        assert_eq!(unbounded_tables, 1);
    }
}
