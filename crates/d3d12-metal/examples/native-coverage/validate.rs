//! Only explicit strict-native compilation earns a library. Link through
//! the real renderer with further shader conversion forbidden.
use crate::report::{Blocker, Category, Check, Key, Phase, Recipe, Report, Stage};
use d3d12_metal::metal::{
    pipeline::{
        lifecycle, preflight_native_graphics, pso_cache, ComputePipeline, GraphicsDesc,
        GraphicsPipeline,
    },
    pso_manifest::blend_from_portable,
};
use dxil_metal::{
    cache::run_cache_only, dxbc::Container, hash::hash128, native::native_target,
    pso_manifest::PsoRecipe, spirv_metal::ApplePlatform, translate_native, BackendKind,
    CompileRequest, CompiledShader, CompilerPolicy, RootSignature, ShaderPipeline, ShaderProducer,
};
use objc2_metal::MTLRenderPipelineState;
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

#[derive(Serialize)]
pub struct DeviceVariant {
    pub portable_recipe_key: Key,
    pub device_key: Key,
    pub icb: bool,
    pub outcome: &'static str,
}

pub struct Validator {
    requested: Phase,
    pipeline: Option<&'static ShaderPipeline>,
    device_ready: bool,
}

fn strict_pipeline() -> Result<&'static ShaderPipeline, String> {
    let p = ShaderPipeline::global().map_err(|e| e.to_string())?;
    if p.policy() != CompilerPolicy::Native
        || p.backend() != BackendKind::InProcess
        || p.cache().config().disk_dir.is_some()
        || p.cache().fallback_dir().is_some()
        || p.manifest().is_some()
    {
        return Err(
            "strict in-process native compilation with memory-only storage required".into(),
        );
    }
    Ok(p)
}

fn device() -> Result<String, String> {
    if native_target().map_err(|e| e.to_string())?.platform != ApplePlatform::MacOS {
        return Err("device linking requires a macOS library target".into());
    }
    let cache = pso_cache()?;
    if cache.dir().is_some() || cache.loaded_archive_count() != 0 {
        return Err("device validation requires an empty memory-only pipeline cache".into());
    }
    lifecycle::enable_programmatic();
    Ok(cache.device_identity_str().into())
}

impl Validator {
    pub fn new(report: &mut Report) -> Self {
        let requested = report.requested;
        let mut pipeline = None;
        if requested >= Phase::Metallib {
            match strict_pipeline() {
                Ok(p) => {
                    report.native_compiler = Some(p.converter_fingerprint().into());
                    pipeline = Some(p);
                }
                Err(e) => report.setup_errors.push(e),
            }
        }
        if requested == Phase::Link {
            match device() {
                Ok(id) => report.device = Some(id),
                Err(e) => report.setup_errors.push(e),
            }
        }
        Self {
            requested,
            pipeline,
            device_ready: report.device.is_some(),
        }
    }

    pub fn validate(
        &self,
        row: &mut Recipe,
        recipe: &PsoRecipe,
        rs: &Arc<RootSignature>,
        requests: &[CompileRequest<'_>],
    ) -> Result<(), Blocker> {
        // A successful stage probe cannot establish compatibility with its
        // partners. Apply the renderer's original-signature check to every
        // graphics recipe, even if several share the exact same stage requests.
        row.translation = Check::Failed;
        let Some(key) = row.policy_key else {
            return Err(row.first_failure().unwrap_or_else(|| {
                Blocker::new(
                    Category::Unsupported,
                    Phase::Preflight,
                    "no verified native path for this group and its generated helpers",
                )
            }));
        };
        let graphics = graphics_desc(recipe, requests)?;
        if let Some(d) = &graphics {
            preflight_native_graphics(d)
                .map_err(|e| Blocker::compiler(Phase::Preflight, e.into()))?;
        }
        if let Some(b) = row.first_failure() {
            return Err(b);
        }
        row.translation = Check::Passed;
        if self.requested < Phase::Metallib {
            return Ok(());
        }

        let p = self.pipeline.ok_or_else(|| {
            Blocker::new(
                Category::Error,
                Phase::Metallib,
                "strict compiler unavailable (see setup_errors)",
            )
        })?;
        row.metallib = Check::Failed;
        let failure = |e| Blocker::compiler(Phase::Metallib, e);
        let shaders = if let Some(d) = &graphics {
            let (vs, ps) = p
                .compile_graphics(key.0, &requests[0], requests.get(1), || {
                    preflight_native_graphics(d).map_err(Into::into)
                })
                .map_err(failure)?;
            std::iter::once(vs).chain(ps).collect::<Vec<_>>()
        } else {
            vec![p
                .compile_compute(key.0, &requests[0])
                .map_err(|e| failure(e).at("cs"))?]
        };
        if shaders.len() != requests.len() || shaders.len() != row.stages.len() {
            return Err(Blocker::new(
                Category::Error,
                Phase::Metallib,
                "incomplete strict shader group",
            ));
        }
        for ((info, req), shader) in row.stages.iter_mut().zip(requests).zip(shaders) {
            if !shader.producer.is_native()
                || Some(shader.producer.as_str()) != info.producer
                || Some(shader.stage) != req.expected_stage
                || Some(shader.function_name.as_str()) != info.metal_entry.as_deref()
                || shader.key != req.cache_key(p.converter_fingerprint())
                || !shader.metallib.starts_with(b"MTLB")
            {
                return Err(Blocker::new(
                    Category::Error,
                    Phase::Metallib,
                    "strict artifact does not match translated request",
                )
                .at(info.stage));
            }
            info.artifact_key = Some(Key(shader.key));
            info.metallib_hash = Some(Key(hash128(&shader.metallib)));
        }
        row.metallib = Check::Passed;
        if self.requested != Phase::Link {
            return Ok(());
        }
        if !self.device_ready {
            return Err(link_error("device unavailable (see setup_errors)"));
        }

        // Only warm in-memory entries from this invocation may reach the PSO.
        // A different request, generated helper or eviction must fail closed.
        row.linked_pso = Check::Failed;
        objc2::rc::autoreleasepool(|_| {
            run_cache_only(|| {
                link(
                    recipe,
                    rs.clone(),
                    requests[0].dxil,
                    graphics.as_ref(),
                    &row.stages,
                )
            })
        })?;
        row.linked_pso = Check::Passed;
        Ok(())
    }

    pub fn finish(self, report: &mut Report) {
        if let Some(p) = self.pipeline {
            let stats = p.stats();
            report.summary.compile_attempts = stats.compiles;
            report.summary.compile_failures = stats.compile_failures;
            if stats.disk_hits != 0 || stats.disk_bytes_written != 0 {
                report
                    .setup_errors
                    .push("unexpected disk shader cache activity".into());
            }
        }
        if !self.device_ready {
            return;
        }
        let snapshot = lifecycle::take_window_snapshot().unwrap_or_else(|| {
            report
                .setup_errors
                .push("missing renderer lifecycle evidence".into());
            Default::default()
        });
        if snapshot.dropped_overflow != 0 || snapshot.archive_hit_count != 0 {
            report
                .setup_errors
                .push("incomplete lifecycle trace or unexpected archive hit".into());
        }
        for e in snapshot.events {
            let c = e.contributor;
            if let (Some(portable), Some(device)) = (c.portable_recipe_key, c.device_key) {
                report.device_variants.push(DeviceVariant {
                    portable_recipe_key: Key(portable),
                    device_key: Key(device),
                    icb: c.variant.icb_enabled,
                    outcome: e.outcome.as_str(),
                });
            } else {
                report
                    .setup_errors
                    .push("renderer did not identify a device variant".into());
            }
        }
        verify_device_keys(report);
    }
}

// A memory hit is usable only when the same device pipeline was actually
// built in this run. Lazy graphics can require two states for one policy key.
pub fn verify_device_keys(report: &mut Report) {
    let mut compiled = BTreeSet::new();
    let mut variants = BTreeMap::new();
    for v in &report.device_variants {
        if v.outcome == lifecycle::CacheOutcomeKind::Compiled.as_str() {
            compiled.insert(v.device_key);
        }
        if compiled.contains(&v.device_key)
            && v.outcome != lifecycle::CacheOutcomeKind::ArchiveHit.as_str()
        {
            variants.insert((v.portable_recipe_key, v.icb), v.device_key);
        }
    }
    for r in &mut report.recipes {
        if r.linked_pso != Check::Passed {
            continue;
        }
        r.device_keys = r
            .required_icb_states
            .iter()
            .filter_map(|&icb| variants.get(&(r.policy_key?, icb)).copied())
            .collect();
        if r.device_keys.is_empty() || r.device_keys.len() != r.required_icb_states.len() {
            r.linked_pso = Check::Failed;
            r.blocker = Some(link_error(
                "missing in-run build for a required device variant",
            ));
        }
    }
}

fn link_error(e: impl Into<String>) -> Blocker {
    Blocker::new(Category::Error, Phase::Link, e)
}

pub fn check_linked<'a>(
    expected: &[Stage],
    actual: impl IntoIterator<Item = &'a CompiledShader>,
) -> Result<(), Blocker> {
    let mut actual = actual.into_iter();
    for s in expected {
        let a = actual
            .next()
            .ok_or_else(|| link_error("renderer skipped a recorded stage"))?;
        if !a.producer.is_native()
            || Some(a.producer.as_str()) != s.producer
            || Some(Key(a.key)) != s.artifact_key
            || Some(Key(hash128(&a.metallib))) != s.metallib_hash
            || Some(a.function_name.as_str()) != s.metal_entry.as_deref()
        {
            return Err(link_error("renderer used a different stage or producer").at(s.stage));
        }
    }
    if actual.next().is_some() {
        return Err(link_error("unexpected linked stage"));
    }
    Ok(())
}

pub fn translate(req: &CompileRequest<'_>, info: &mut Stage) -> Result<(), Blocker> {
    let failure = |e| Blocker::compiler(Phase::Translate, e);
    let original = Container::parse(req.dxil).map_err(failure)?;
    let expected = if original.is_sm4_bytecode() {
        ShaderProducer::NativeDxbc
    } else {
        ShaderProducer::NativeDxil
    };
    let t = translate_native(req).map_err(failure)?;
    if t.producer != expected
        || Some(t.reflection.stage) != req.expected_stage
        || t.msl.is_empty()
        || t.reflection.function_name.is_empty()
    {
        return Err(Blocker::new(
            Category::Error,
            Phase::Translate,
            "expected original-format native MSL for requested stage",
        ));
    }
    info.source_entry = Some(t.source_entry);
    info.producer = Some(t.producer.as_str());
    info.metal_entry = Some(t.reflection.function_name);
    info.msl_hash = Some(Key(hash128(t.msl.as_bytes())));
    Ok(())
}

fn graphics_desc<'a>(
    recipe: &PsoRecipe,
    requests: &[CompileRequest<'a>],
) -> Result<Option<GraphicsDesc<'a>>, Blocker> {
    match recipe {
        PsoRecipe::Compute { .. } if requests.len() == 1 => Ok(None),
        PsoRecipe::Graphics {
            ps_hash,
            blend,
            sample_mask,
            input_layout,
            strip_cut,
            topology_type,
            rtv_formats,
            dsv_format,
            sample_count,
            ..
        } if requests.len() == 1 + usize::from(ps_hash.is_some()) => Ok(Some(GraphicsDesc {
            vs: requests[0].dxil,
            ps: requests.get(1).map(|r| r.dxil),
            blend: blend_from_portable(*blend),
            sample_mask: *sample_mask,
            raster: Default::default(),
            depth_stencil: Default::default(),
            input_layout: input_layout.clone(),
            strip_cut: *strip_cut,
            topology_type: *topology_type,
            rtv_formats: rtv_formats.clone(),
            dsv_format: *dsv_format,
            sample_count: *sample_count,
        })),
        _ => Err(Blocker::new(
            Category::Error,
            Phase::Preflight,
            "incomplete native group request",
        )),
    }
}

fn link(
    recipe: &PsoRecipe,
    rs: Arc<RootSignature>,
    first_shader: &[u8],
    graphics: Option<&GraphicsDesc<'_>>,
    stages: &[Stage],
) -> Result<(), Blocker> {
    let label = "native-coverage";
    match recipe {
        PsoRecipe::Compute {
            pin_tg, immut_opt, ..
        } => {
            let p =
                ComputePipeline::new_with_all_opts(rs, first_shader, label, *pin_tg, *immut_opt)
                    .map_err(link_error)?;
            check_linked(stages, [p.shader.as_ref()])
        }
        PsoRecipe::Graphics {
            lazy_icb,
            with_icb,
            immut_opt,
            pso_opt_v2,
            ..
        } => {
            let d = graphics.ok_or_else(|| link_error("missing graphics descriptor"))?;
            let p = GraphicsPipeline::new_with_pso_opts(
                rs,
                d,
                label,
                *lazy_icb,
                *immut_opt,
                *pso_opt_v2,
            )
            .map_err(link_error)?;
            check_linked(
                stages,
                std::iter::once(p.vs.as_ref()).chain(p.ps.as_deref()),
            )?;
            if *with_icb
                && !p
                    .icb_pso()
                    .map_err(link_error)?
                    .supportIndirectCommandBuffers()
            {
                return Err(link_error("missing graphics ICB variant"));
            }
            Ok(())
        }
        _ => Err(link_error("missing native group link adapter")),
    }
}
