//! Portable PSO manifest (`records.p2m`) integrity, DXR, blend/format, and
//! native-readiness auditor (`pso-audit`).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;

use anyhow::{Context, Result};
use dxil_metal::dxbc::ProgramKind;
use dxil_metal::pso_manifest::{
    PortableBlendDesc, PortablePsoManifest, PsoRecipe, RECORDS_FILE,
};

use super::{
    is_integer_dxgi_format, narrow_float_dxgi_name, normalize_error, AuditReport, Bucket, Finding,
    SectionSummary, Severity,
};
use crate::json_output::JsonValue;

#[derive(Debug, Clone)]
pub struct PsoAuditOptions {
    pub verify_blobs: bool,
    pub check_native: bool,
    pub max_samples: usize,
}

impl Default for PsoAuditOptions {
    fn default() -> Self {
        Self {
            verify_blobs: false,
            check_native: false,
            max_samples: 8,
        }
    }
}

fn is_dual_source_blend(b: u32) -> bool {
    (16..=19).contains(&b)
}

fn inspect_raster_state(
    key: u128,
    kind: &str,
    blend: &PortableBlendDesc,
    sample_mask: u32,
    sample_count: u32,
    rtv_formats: &[u32],
    dsv_format: u32,
    max_samples: usize,
    buckets: &mut BTreeMap<String, Bucket>,
) {
    let label = || format!("{kind}:{key:016x}");
    if rtv_formats.is_empty() && dsv_format == 0 {
        buckets
            .entry("pso_attachmentless".into())
            .or_default()
            .record(max_samples, || format!("{} samples={sample_count}", label()));
    }
    let sc = sample_count.max(1);
    let full = if sc >= 32 { u32::MAX } else { (1u32 << sc) - 1 };
    if sc > 1 && (sample_mask & full) != full {
        buckets
            .entry("pso_msaa_partial_sample_mask".into())
            .or_default()
            .record(max_samples, || {
                format!("{} samples={sc} mask={sample_mask:#x}", label())
            });
    }
    if blend.alpha_to_coverage_enable != 0 {
        buckets
            .entry("pso_alpha_to_coverage".into())
            .or_default()
            .record(max_samples, label);
    }
    let mut logged_int = false;
    let mut logged_dual = false;
    let mut logged_logic = false;
    let mut logged_narrow = false;
    for (i, &fmt) in rtv_formats.iter().enumerate().take(8) {
        let rt = blend.render_target[if blend.independent_blend_enable != 0 { i } else { 0 }];
        if rt.blend_enable != 0 && is_integer_dxgi_format(fmt) && !logged_int {
            logged_int = true;
            buckets
                .entry("pso_integer_rt_blend".into())
                .or_default()
                .record(max_samples, || format!("{} RT{i} fmt={fmt}", label()));
        }
        if rt.blend_enable != 0
            && !logged_dual
            && [
                rt.src_blend,
                rt.dest_blend,
                rt.src_blend_alpha,
                rt.dest_blend_alpha,
            ]
            .into_iter()
            .any(is_dual_source_blend)
        {
            logged_dual = true;
            buckets
                .entry("pso_dual_source_blend".into())
                .or_default()
                .record(max_samples, || format!("{} RT{i}", label()));
        }
        if rt.logic_op_enable != 0 && !logged_logic {
            logged_logic = true;
            buckets
                .entry("pso_logic_op".into())
                .or_default()
                .record(max_samples, || format!("{} RT{i} op={}", label(), rt.logic_op));
        }
        if !logged_narrow {
            if let Some(name) = narrow_float_dxgi_name(fmt) {
                logged_narrow = true;
                buckets
                    .entry("pso_narrow_float_rtv".into())
                    .or_default()
                    .record(max_samples, || format!("{} RT{i} {name}", label()));
            }
        }
    }
}

pub fn audit_pso_manifests(targets: &[PathBuf], opts: &PsoAuditOptions) -> Result<AuditReport> {
    let mut dirs = Vec::new();
    for t in targets {
        if t.is_file() && t.file_name().and_then(|n| n.to_str()) == Some(RECORDS_FILE) {
            if let Some(p) = t.parent() {
                dirs.push(p.to_path_buf());
            }
        } else if t.is_dir() && t.join(RECORDS_FILE).is_file() {
            dirs.push(t.clone());
        } else if t.is_dir() {
            let mut found = false;
            for entry in std::fs::read_dir(t).with_context(|| format!("read {}", t.display()))? {
                let p = entry?.path();
                if p.is_dir() && p.join(RECORDS_FILE).is_file() {
                    dirs.push(p);
                    found = true;
                }
            }
            if !found {
                anyhow::bail!("no {RECORDS_FILE} found under {}", t.display());
            }
        } else {
            anyhow::bail!("not a PSO manifest ({RECORDS_FILE}): {}", t.display());
        }
    }
    dirs.sort();
    dirs.dedup();

    let mut report = AuditReport::default();
    let mut buckets: BTreeMap<String, Bucket> = BTreeMap::new();
    let mut native_mesh_errs: BTreeMap<String, Bucket> = BTreeMap::new();

    let mut total_recipes = 0usize;
    let mut total_compute = 0usize;
    let mut total_graphics = 0usize;
    let mut total_mesh = 0usize;
    let mut total_geometry = 0usize;
    let mut total_tess = 0usize;
    let mut total_rt = 0usize;
    let mut total_missing_blobs = 0usize;
    let mut total_corrupt_blobs = 0usize;
    let mut mesh_preflight_ok = 0usize;
    let mut mesh_preflight_fail = 0usize;

    for dir in &dirs {
        let manifest = PortablePsoManifest::load(dir)
            .map_err(|e| anyhow::anyhow!("load PSO manifest {}: {e}", dir.display()))?;
        let summary = manifest.inspect(opts.verify_blobs);
        total_recipes += summary.unique_recipes;
        total_compute += summary.compute;
        total_graphics += summary.graphics + summary.graphics_icb;
        total_mesh += summary.mesh + summary.mesh_icb;
        total_geometry += summary.geometry;
        total_tess += summary.tessellation;
        total_rt += summary.raytracing;
        total_missing_blobs += summary.missing_blobs;
        total_corrupt_blobs += summary.corrupt_blobs;

        if !summary.clean_tail {
            buckets
                .entry("pso_manifest_torn_tail".into())
                .or_default()
                .record(opts.max_samples, || dir.display().to_string());
        }
        if summary.missing_blobs > 0 {
            let b = buckets.entry("pso_missing_blobs".into()).or_default();
            b.count += summary.missing_blobs as u64;
            if b.samples.len() < opts.max_samples {
                b.samples
                    .push(format!("{}: {} missing blob(s)", dir.display(), summary.missing_blobs));
            }
        }
        if summary.corrupt_blobs > 0 {
            let b = buckets.entry("pso_corrupt_blobs".into()).or_default();
            b.count += summary.corrupt_blobs as u64;
            if b.samples.len() < opts.max_samples {
                b.samples
                    .push(format!("{}: {} corrupt blob(s)", dir.display(), summary.corrupt_blobs));
            }
        }

        let mut seen = HashSet::with_capacity(manifest.entries.len());
        for e in &manifest.entries {
            if !seen.insert(e.key) {
                continue;
            }
            match &e.recipe {
                PsoRecipe::Graphics {
                    blend,
                    sample_mask,
                    sample_count,
                    rtv_formats,
                    dsv_format,
                    ..
                } => inspect_raster_state(
                    e.key,
                    e.recipe.kind_name(),
                    blend,
                    *sample_mask,
                    *sample_count,
                    rtv_formats,
                    *dsv_format,
                    opts.max_samples,
                    &mut buckets,
                ),
                PsoRecipe::Mesh {
                    as_hash,
                    ms_hash,
                    ps_hash,
                    blend,
                    sample_mask,
                    sample_count,
                    rtv_formats,
                    dsv_format,
                    ..
                } => {
                    inspect_raster_state(
                        e.key,
                        e.recipe.kind_name(),
                        blend,
                        *sample_mask,
                        *sample_count,
                        rtv_formats,
                        *dsv_format,
                        opts.max_samples,
                        &mut buckets,
                    );
                    if opts.check_native {
                        let as_b = as_hash.and_then(|h| manifest.read_blob(h).ok());
                        let ms_b = manifest.read_blob(*ms_hash).ok();
                        let ps_b = ps_hash.and_then(|h| manifest.read_blob(h).ok());
                        if let Some(ms) = ms_b.as_deref() {
                            match dxil_metal::preflight_native_mesh(
                                as_b.as_deref(),
                                ms,
                                ps_b.as_deref(),
                            ) {
                                Ok(()) => mesh_preflight_ok += 1,
                                Err(err) => {
                                    mesh_preflight_fail += 1;
                                    let reason = normalize_error(&err.to_string());
                                    native_mesh_errs
                                        .entry(reason)
                                        .or_default()
                                        .record(opts.max_samples, || {
                                            format!("mesh:{:016x}", e.key)
                                        });
                                }
                            }
                        }
                    }
                }
                PsoRecipe::Geometry {
                    blend,
                    sample_mask,
                    sample_count,
                    rtv_formats,
                    dsv_format,
                    ..
                } => {
                    buckets
                        .entry("pso_geometry_emulated".into())
                        .or_default()
                        .record(opts.max_samples, || format!("geometry:{:016x}", e.key));
                    inspect_raster_state(
                        e.key,
                        "geometry",
                        blend,
                        *sample_mask,
                        *sample_count,
                        rtv_formats,
                        *dsv_format,
                        opts.max_samples,
                        &mut buckets,
                    );
                }
                PsoRecipe::Tessellation {
                    gs_hash,
                    blend,
                    sample_mask,
                    sample_count,
                    rtv_formats,
                    dsv_format,
                    ..
                } => {
                    let id = if gs_hash.is_some() {
                        "pso_tessellation_with_gs"
                    } else {
                        "pso_tessellation"
                    };
                    buckets
                        .entry(id.into())
                        .or_default()
                        .record(opts.max_samples, || format!("{id}:{:016x}", e.key));
                    inspect_raster_state(
                        e.key,
                        "tessellation",
                        blend,
                        *sample_mask,
                        *sample_count,
                        rtv_formats,
                        *dsv_format,
                        opts.max_samples,
                        &mut buckets,
                    );
                }
                PsoRecipe::Raytracing { state } => {
                    if let Err(err) = state.validate() {
                        buckets
                            .entry("dxr_invalid_recipe".into())
                            .or_default()
                            .record(opts.max_samples, || {
                                format!("rt:{:016x}: {err}", e.key)
                            });
                    }
                    // Detect distinct DXIL blobs sharing the same unaliased hit-stage target_name
                    // (the exact collision pattern exercised by AddToStateObject aliasing).
                    let mut target_hashes: HashMap<(&str, ProgramKind), HashSet<u128>> =
                        HashMap::new();
                    for exp in state.exports.values() {
                        if matches!(
                            exp.kind,
                            ProgramKind::ClosestHit
                                | ProgramKind::AnyHit
                                | ProgramKind::Intersection
                        ) {
                            target_hashes
                                .entry((exp.target_name.as_str(), exp.kind))
                                .or_default()
                                .insert(exp.dxil_hash);
                        }
                    }
                    for ((target, kind), hashes) in target_hashes {
                        if hashes.len() > 1 {
                            buckets
                                .entry("dxr_colliding_hit_stage_target".into())
                                .or_default()
                                .record(opts.max_samples, || {
                                    format!(
                                        "rt:{:016x} {:?} '{}' shared by {} DXIL libraries",
                                        e.key,
                                        kind,
                                        target,
                                        hashes.len()
                                    )
                                });
                        }
                    }
                    if state.hit_groups.len() >= 256 {
                        buckets
                            .entry("dxr_large_hit_group_table".into())
                            .or_default()
                            .record(opts.max_samples, || {
                                format!(
                                    "rt:{:016x} hit_groups={} exports={}",
                                    e.key,
                                    state.hit_groups.len(),
                                    state.exports.len()
                                )
                            });
                    }
                    if let Some(pc) = state.pipeline_config {
                        if pc.MaxTraceRecursionDepth > 1 {
                            buckets
                                .entry("dxr_recursive_trace".into())
                                .or_default()
                                .record(opts.max_samples, || {
                                    format!(
                                        "rt:{:016x} max_recursion={}",
                                        e.key, pc.MaxTraceRecursionDepth
                                    )
                                });
                        }
                    }
                    if let Some(sc) = state.shader_config {
                        if sc.MaxPayloadSizeInBytes > 256 {
                            buckets
                                .entry("dxr_large_payload".into())
                                .or_default()
                                .record(opts.max_samples, || {
                                    format!(
                                        "rt:{:016x} payload={}B",
                                        e.key, sc.MaxPayloadSizeInBytes
                                    )
                                });
                        }
                    }
                }
                _ => {}
            }
        }
    }

    let mut metrics = BTreeMap::new();
    metrics.insert("manifests".into(), JsonValue::UInt(dirs.len() as u64));
    metrics.insert("unique_recipes".into(), JsonValue::UInt(total_recipes as u64));
    metrics.insert("compute".into(), JsonValue::UInt(total_compute as u64));
    metrics.insert("graphics".into(), JsonValue::UInt(total_graphics as u64));
    metrics.insert("mesh".into(), JsonValue::UInt(total_mesh as u64));
    metrics.insert("geometry".into(), JsonValue::UInt(total_geometry as u64));
    metrics.insert("tessellation".into(), JsonValue::UInt(total_tess as u64));
    metrics.insert("raytracing".into(), JsonValue::UInt(total_rt as u64));
    metrics.insert(
        "missing_blobs".into(),
        JsonValue::UInt(total_missing_blobs as u64),
    );
    metrics.insert(
        "corrupt_blobs".into(),
        JsonValue::UInt(total_corrupt_blobs as u64),
    );
    if opts.check_native {
        metrics.insert(
            "mesh_preflight_ok".into(),
            JsonValue::UInt(mesh_preflight_ok as u64),
        );
        metrics.insert(
            "mesh_preflight_fail".into(),
            JsonValue::UInt(mesh_preflight_fail as u64),
        );
    }

    report.sections.push(SectionSummary {
        name: "pso-audit",
        headline: format!(
            "{} manifest(s), {} unique recipes (cs={} gfx={} mesh={} gs={} tess={} rt={}), missing_blobs={} corrupt_blobs={}",
            dirs.len(),
            total_recipes,
            total_compute,
            total_graphics,
            total_mesh,
            total_geometry,
            total_tess,
            total_rt,
            total_missing_blobs,
            total_corrupt_blobs,
        ),
        metrics,
    });

    let specs: &[(&str, Severity, &str, &str, Option<&str>)] = &[
        (
            "pso_missing_blobs",
            Severity::Error,
            "Missing referenced PSO blobs",
            "One or more records.p2m recipes reference a blob absent from blobs/",
            Some("Re-record or merge missing blobs with `cargo opsdb -- shader-merge` before prewarming."),
        ),
        (
            "pso_corrupt_blobs",
            Severity::Error,
            "Corrupt PSO blobs (XXH128 mismatch)",
            "Blob file contents failed XXH128 verification against its manifest key",
            None,
        ),
        (
            "dxr_invalid_recipe",
            Severity::Error,
            "Invalid DXR state-object recipe",
            "RayStateRecipe::validate() rejected this recorded DXR state object",
            None,
        ),
        (
            "pso_integer_rt_blend",
            Severity::Info,
            "Blend enabled on integer RTV",
            "D3D12 ignores blending on integer formats (sanitized at runtime by resolve_render_targets_and_blend_with while preserving write_mask)",
            None,
        ),
        (
            "pso_manifest_torn_tail",
            Severity::Warn,
            "Torn records.p2m tail",
            "Manifest ended mid-record (typically a crash/SIGKILL mid-flush); valid prefix was recovered",
            None,
        ),
        (
            "pso_logic_op",
            Severity::Warn,
            "LogicOp blend enabled",
            "Metal render pipeline descriptors do not support D3D12 integer logic ops natively",
            None,
        ),
        (
            "pso_dual_source_blend",
            Severity::Warn,
            "Dual-source blending",
            "Uses SRC1_* blend factors",
            None,
        ),
        (
            "pso_attachmentless",
            Severity::Warn,
            "Attachment-less raster pipeline",
            "Declares zero RTV formats and no DSV format (check renderTargetArrayLength / default sample count)",
            None,
        ),
        (
            "pso_msaa_partial_sample_mask",
            Severity::Warn,
            "MSAA with partial SampleMask",
            "Requires static [[sample_mask]] emission or explicit mask handling",
            None,
        ),
        (
            "pso_tessellation_with_gs",
            Severity::Warn,
            "Tessellation + Geometry shader pipeline",
            "Emulated via VS+stage_in+HS and GS+HS+DS static linking; all stages must agree on compatibility flags",
            None,
        ),
        (
            "dxr_colliding_hit_stage_target",
            Severity::Info,
            "Colliding DXR hit-stage target names",
            "Multiple distinct DXIL libraries define the same hit-stage target name (handled via AddToStateObject aliasing)",
            None,
        ),
        (
            "dxr_large_hit_group_table",
            Severity::Info,
            "Large DXR hit-group table",
            "State object contains >= 256 hit groups (cold relink / compile cost candidate)",
            None,
        ),
        (
            "dxr_recursive_trace",
            Severity::Info,
            "Recursive DXR pipeline",
            "MaxTraceRecursionDepth > 1",
            None,
        ),
        (
            "dxr_large_payload",
            Severity::Info,
            "Large DXR ray payload",
            "MaxPayloadSizeInBytes > 256",
            None,
        ),
        (
            "pso_tessellation",
            Severity::Info,
            "Tessellation pipeline (VS+HS+DS)",
            "Emulated via object/mesh static linking; all linked stages share VERTEX_POSITION_INF_TO_NAN",
            None,
        ),
        (
            "pso_geometry_emulated",
            Severity::Info,
            "Geometry-shader pipeline (VS+GS)",
            "Emulated via object/mesh pipeline stages",
            None,
        ),
        (
            "pso_alpha_to_coverage",
            Severity::Info,
            "Alpha-to-coverage enabled",
            "Pipeline enables AlphaToCoverageEnable",
            None,
        ),
        (
            "pso_narrow_float_rtv",
            Severity::Info,
            "Narrow-float render target",
            "Uses R16F/RG16F/RGBA16F/R11G11B10F/R9G9B9E5 RTV (overflows on GPUs lacking hardware saturation)",
            Some("If bright highlights turn into black/white NaN boxes on newer Apple GPUs, test `PORT_F16_SATURATE = \"1\"`."),
        ),
    ];

    for &(id, severity, title, detail, hint) in specs {
        if let Some(b) = buckets.remove(id) {
            report.findings.push(Finding {
                id: id.into(),
                severity,
                category: "pso",
                title: title.into(),
                count: b.count,
                mitigated: matches!(
                    id,
                    "dxr_colliding_hit_stage_target"
                        | "pso_tessellation"
                        | "pso_tessellation_with_gs"
                        | "pso_integer_rt_blend"
                ),
                detail: detail.into(),
                samples: b.samples,
                hint: hint.map(str::to_string),
            });
        }
    }

    if !native_mesh_errs.is_empty() {
        let mut ranked: Vec<(String, Bucket)> = native_mesh_errs.into_iter().collect();
        ranked.sort_by(|a, b| b.1.count.cmp(&a.1.count).then_with(|| a.0.cmp(&b.0)));
        let total: u64 = ranked.iter().map(|(_, b)| b.count).sum();
        let samples = ranked
            .iter()
            .take(opts.max_samples)
            .map(|(reason, b)| format!("x{}: {reason}", b.count))
            .collect();
        report.findings.push(Finding {
            id: "native_mesh_preflight_gap".into(),
            severity: Severity::Warn,
            category: "pso",
            title: "Native mesh-shader preflight rejections".into(),
            count: total,
            mitigated: false,
            detail: format!(
                "{total} unique mesh recipe(s) declined by native mesh link preflight ({} unique reason(s))",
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
    use dxil_metal::pso_manifest::{
        encode_recipe, ray::RayExport, PortableRtBlendDesc, RayStateRecipe,
    };

    #[test]
    fn detects_integer_rt_blend_attachmentless_and_dxr_collision() {
        let dir = crate::bundle_common::TempDirGuard::create_private("port-gpu-pso").unwrap();
        let mut rt_state = RayStateRecipe {
            ty: 4,
            ..Default::default()
        };
        rt_state.exports.insert(
            "CH_0".into(),
            RayExport {
                target_name: "ClosestHit".into(),
                kind: ProgramKind::ClosestHit,
                dxil_hash: 1,
            },
        );
        rt_state.exports.insert(
            "CH_1".into(),
            RayExport {
                target_name: "ClosestHit".into(),
                kind: ProgramKind::ClosestHit,
                dxil_hash: 2,
            },
        );
        let mut blend = PortableBlendDesc::default();
        blend.render_target[0] = PortableRtBlendDesc {
            blend_enable: 1,
            src_blend: 16, // SRC1_COLOR
            ..Default::default()
        };
        let recipes = [
            PsoRecipe::Graphics {
                rs_hash: 10,
                vs_hash: 11,
                ps_hash: Some(12),
                blend,
                sample_mask: 1,
                input_layout: Vec::new(),
                strip_cut: 0,
                topology_type: 3,
                rtv_formats: vec![42], // R32_UINT
                dsv_format: 0,
                sample_count: 4,
                lazy_icb: false,
                with_icb: false,
                immut_opt: false,
                pso_opt_v2: false,
            },
            PsoRecipe::Graphics {
                rs_hash: 10,
                vs_hash: 11,
                ps_hash: None,
                blend: PortableBlendDesc::default(),
                sample_mask: u32::MAX,
                input_layout: Vec::new(),
                strip_cut: 0,
                topology_type: 3,
                rtv_formats: Vec::new(),
                dsv_format: 0,
                sample_count: 1,
                lazy_icb: false,
                with_icb: false,
                immut_opt: false,
                pso_opt_v2: false,
            },
            PsoRecipe::Raytracing {
                state: Box::new(rt_state),
            },
        ];
        let mut raw = Vec::new();
        for r in &recipes {
            let p = encode_recipe(r);
            raw.extend_from_slice(&(p.len() as u32).to_le_bytes());
            raw.extend_from_slice(&p);
            raw.extend_from_slice(&dxil_metal::hash::xxh64(&p, 0).to_le_bytes());
        }
        std::fs::write(dir.path().join(RECORDS_FILE), raw).unwrap();

        let rep = audit_pso_manifests(&[dir.path().to_path_buf()], &PsoAuditOptions::default()).unwrap();
        let has = |id: &str| rep.findings.iter().any(|f| f.id == id);
        assert!(has("pso_missing_blobs"));
        assert!(has("pso_integer_rt_blend"));
        assert!(has("pso_dual_source_blend"));
        assert!(has("pso_msaa_partial_sample_mask"));
        assert!(has("pso_attachmentless"));
        assert!(has("dxr_colliding_hit_stage_target"));
    }
}
