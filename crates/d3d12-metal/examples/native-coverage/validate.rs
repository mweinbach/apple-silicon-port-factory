//! Only explicit strict-native compilation earns a library. Link through
//! the real renderer with further shader conversion forbidden.
mod batch;
pub use batch::{Batch, RetrySerial};

use crate::{
    group::Group,
    report::{Blocker, Category, Check, Key, Phase, Recipe, Report, Stage},
};
use d3d12_metal::metal::pipeline::{lifecycle, pso_cache};
use dxil_metal::{
    cache::run_cache_only,
    dxbc::Container,
    hash::hash128,
    native::{native_target, translate_for_dispatch},
    spirv_metal::ApplePlatform,
    BackendKind, CompileOptions, CompileRequest, CompiledShader, CompilerPolicy, RootSignature,
    ShaderPipeline, ShaderProducer, ShaderStage,
};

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
    pub evidence: &'static str,
}

pub struct Validator {
    requested: Phase,
    build_recipes: BTreeSet<Key>,
    pipeline: Option<&'static ShaderPipeline>,
    device_ready: bool,
    pub mixed: Option<String>,
    direct: Vec<DeviceVariant>,
}

type StageInput<'a> = (&'a [u8], ShaderStage, CompileOptions);

// Keep the original renderer descriptor and options through both operations.
// Only verified blob slices are borrowed from the inventory.
pub struct Build<'a> {
    pipeline: &'static ShaderPipeline,
    key: Key,
    group: Group<'a>,
    rs: Arc<RootSignature>,
    inputs: Vec<StageInput<'a>>,
    expected: Vec<(Option<ShaderStage>, u128)>,
}

fn requests<'a>(rs: &'a RootSignature, inputs: &'a [StageInput<'_>]) -> Vec<CompileRequest<'a>> {
    inputs
        .iter()
        .map(|(bytes, stage, opts)| CompileRequest::new(bytes, Some(rs), opts).stage(*stage))
        .collect()
}

impl Build<'_> {
    fn keys(&self) -> impl Iterator<Item = u128> + '_ {
        self.expected.iter().map(|&(_, key)| key)
    }

    fn compile(&self) -> Result<Vec<Arc<CompiledShader>>, Blocker> {
        let requests = requests(&self.rs, &self.inputs);
        self.group
            .build(self.pipeline, self.key, &requests, &self.rs)
    }
}

pub(crate) fn strict_pipeline() -> Result<&'static ShaderPipeline, String> {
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
            build_recipes: report.build_recipes.clone(),
            pipeline,
            device_ready: report.device.is_some(),
            mixed: report.mixed_compiler.clone(),
            direct: vec![],
        }
    }

    pub fn prepare<'a>(
        &self,
        row: &mut Recipe,
        group: Group<'a>,
        rs: Arc<RootSignature>,
        inputs: Vec<StageInput<'a>>,
    ) -> Result<Option<Build<'a>>, Blocker> {
        // A successful stage probe cannot establish compatibility with its
        // partners. Apply the renderer's original-signature check to every
        // graphics recipe, even if several share the exact same stage requests.
        row.translation = Check::Failed;
        let key = row.renderer_recipe_key.ok_or_else(|| {
            Blocker::new(
                Category::Error,
                Phase::Preflight,
                "missing renderer identity",
            )
        })?;
        let requests = requests(&rs, &inputs);
        group.lookup_keys(&rs, key, self.mixed.as_deref(), &requests, row)?;
        group
            .preflight()
            .map_err(|e| Blocker::compiler(Phase::Preflight, e))?;
        if let Some(b) = row.first_failure() {
            return Err(b);
        }
        let Some(pipeline) = self.begin_build(row)? else {
            return Ok(None);
        };
        let expected = requests
            .iter()
            .map(|r| {
                (
                    r.expected_stage,
                    r.cache_key(pipeline.converter_fingerprint()),
                )
            })
            .collect();
        Ok(Some(Build {
            pipeline,
            key,
            group,
            rs,
            inputs,
            expected,
        }))
    }

    fn validate_build(
        &self,
        row: &mut Recipe,
        build: Build<'_>,
        shaders: Vec<Arc<CompiledShader>>,
    ) -> Result<(), Blocker> {
        if shaders.len() != build.expected.len() || shaders.len() != row.stages.len() {
            return Err(Blocker::new(
                Category::Error,
                Phase::Metallib,
                "incomplete strict shader group",
            ));
        }
        for ((info, (stage, key)), shader) in row.stages.iter_mut().zip(build.expected).zip(shaders)
        {
            if !shader.producer.is_native()
                || Some(shader.producer.as_str()) != info.producer
                || Some(shader.stage) != stage
                || shader.reflection.stage != shader.stage
                || shader.reflection.function_name != shader.function_name
                || Some(shader.function_name.as_str()) != info.metal_entry.as_deref()
                || shader.key != key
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
        if !self.begin_link(row)? {
            return Ok(());
        }

        // Only warm in-memory entries from this invocation may reach the PSO.
        // A different request, generated helper or eviction must fail closed.
        objc2::rc::autoreleasepool(|_| run_cache_only(|| build.group.link(build.rs, &row.stages)))?;
        row.linked_pso = Check::Passed;
        Ok(())
    }

    pub fn begin_build(
        &self,
        row: &mut Recipe,
    ) -> Result<Option<&'static ShaderPipeline>, Blocker> {
        row.translation = Check::Passed;
        if self.requested < Phase::Metallib
            || (!self.build_recipes.is_empty()
                && !self.build_recipes.contains(&row.portable_recipe_key))
        {
            return Ok(None);
        }
        let p = self.pipeline.ok_or_else(|| {
            Blocker::new(
                Category::Error,
                Phase::Metallib,
                "strict compiler unavailable (see setup_errors)",
            )
        })?;
        row.metallib = Check::Failed;
        Ok(Some(p))
    }

    pub fn begin_link(&self, row: &mut Recipe) -> Result<bool, Blocker> {
        row.metallib = Check::Passed;
        if self.requested != Phase::Link {
            return Ok(false);
        }
        if !self.device_ready {
            return Err(link_error("device unavailable (see setup_errors)"));
        }
        row.linked_pso = Check::Failed;
        Ok(true)
    }

    // Some renderer paths create a pipeline outside raster/compute lifecycle
    // tracing. Isolate the exact link and require one fresh device build.
    pub fn link_direct(
        &mut self,
        row: &mut Recipe,
        evidence: &'static str,
        link: impl FnOnce(&dxil_metal::pso_cache::PipelineCache) -> Result<Key, Blocker>,
    ) -> Result<(), Blocker> {
        let cache = pso_cache().map_err(link_error)?;
        let before = cache.stats();
        let key = objc2::rc::autoreleasepool(|_| run_cache_only(|| link(cache)))?;
        self.record_direct_build(row, key, before, cache.stats(), evidence)
    }

    pub fn record_direct_build(
        &mut self,
        row: &mut Recipe,
        key: Key,
        before: dxil_metal::pso_cache::PipelineCacheStats,
        after: dxil_metal::pso_cache::PipelineCacheStats,
        evidence: &'static str,
    ) -> Result<(), Blocker> {
        if after.compiles != before.compiles + 1
            || after.archive_hits != before.archive_hits
            || after.memory_hits != before.memory_hits
            || after.failures != before.failures
        {
            return Err(link_error("expected one isolated device pipeline build"));
        }
        self.direct.push(DeviceVariant {
            portable_recipe_key: row.portable_recipe_key,
            device_key: key,
            icb: false,
            outcome: lifecycle::CacheOutcomeKind::Compiled.as_str(),
            evidence,
        });
        row.linked_pso = Check::Passed;
        Ok(())
    }

    pub fn finish(self, report: &mut Report) {
        if let Some(p) = self.pipeline {
            let stats = p.stats();
            report.summary.msl_reuse = p.msl_reuse_stats();
            report.summary.standalone_reuse = p.standalone_reuse_stats();
            if report
                .summary
                .standalone_reuse
                .is_some_and(|s| s.failures != 0)
            {
                report
                    .setup_errors
                    .push("a pinned standalone library failed validation".into());
            }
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
        report.device_variants = self.direct;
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
                    evidence: "renderer_lifecycle",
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
            && [
                lifecycle::CacheOutcomeKind::Compiled,
                lifecycle::CacheOutcomeKind::MemoryHit,
                lifecycle::CacheOutcomeKind::InFlightWaitHit,
            ]
            .iter()
            .any(|kind| v.outcome == kind.as_str())
        {
            variants
                .entry((v.portable_recipe_key, v.icb))
                .or_insert_with(BTreeSet::new)
                .insert(v.device_key);
        }
    }
    for r in &mut report.recipes {
        if r.linked_pso != Check::Passed {
            continue;
        }
        r.device_keys = r
            .required_icb_states
            .iter()
            .filter_map(|&icb| {
                let keys = variants.get(&(r.renderer_recipe_key?, icb))?;
                if keys.len() == 1 {
                    keys.first().copied()
                } else {
                    None
                }
            })
            .collect();
        if r.device_keys.is_empty() || r.device_keys.len() != r.required_icb_states.len() {
            r.linked_pso = Check::Failed;
            r.blocker = Some(link_error(
                "missing or ambiguous in-run build for a required device variant",
            ));
        }
    }
}

pub fn link_error(e: impl Into<String>) -> Blocker {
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
            || Some(a.stage) != s.expected_stage
            || a.reflection.stage != a.stage
            || a.reflection.function_name != a.function_name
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
    let t = translate_for_dispatch(req).map_err(failure)?;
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
    info.source_notes = t.source_notes();
    info.expected_stage = Some(t.reflection.stage);
    info.source_entry = Some(t.source_entry);
    info.producer = Some(t.producer.as_str());
    info.metal_entry = Some(t.reflection.function_name);
    info.msl_hash = Some(Key(hash128(t.msl.as_bytes())));
    Ok(())
}
