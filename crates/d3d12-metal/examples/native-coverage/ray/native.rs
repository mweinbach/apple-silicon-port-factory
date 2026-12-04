//! One native DXR library contains the dispatch kernel and all executable
//! records. Count it once. Retain the original public aliases in the report.
use crate::{
    report::{Blocker, Category, Check, Key, Phase, Recipe},
    validate::{link_error, Validator},
};
use d3d12_metal::{
    metal::pipeline::pso_cache,
    rt::{
        native,
        pipeline::{StateObject, StateObjectDesc},
    },
};
use dxil_metal::{
    cache::{ray_dispatch_key, run_cache_only},
    dxbc::ProgramKind,
    hash::hash128,
    native_dxil::{self, ray},
    pso_manifest::RayStateRecipe,
    ray::Dispatch,
    CompileOptions, ShaderProducer, ShaderStage,
};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Serialize)]
pub(super) struct NativeLink {
    layout_key: Key,
    records: BTreeMap<String, Vec<String>>,
    producer: &'static str,
    metal_entry: &'static str,
    msl_hash: Key,
    artifact_key: Option<Key>,
    metallib_hash: Option<Key>,
}

// Compare the translator's actual record/entry pairs with the graph, including
// every use of an export imported by multiple hit groups.
fn records(
    state: &RayStateRecipe,
    t: &ray::Translation,
) -> Result<BTreeMap<String, Vec<String>>, Blocker> {
    let mut records = BTreeMap::new();
    let mut used = BTreeSet::new();
    for (name, e) in &state.exports {
        if matches!(
            e.kind,
            ProgramKind::RayGeneration | ProgramKind::Miss | ProgramKind::Callable
        ) {
            records.insert(name.clone(), vec![name.clone()]);
        }
    }
    for (name, g) in &state.hit_groups {
        let aliases = [&g.intersection, &g.any_hit, &g.closest_hit]
            .into_iter()
            .flatten()
            .cloned()
            .collect();
        records.insert(name.clone(), aliases);
    }
    let mut expected = Vec::new();
    for (record, aliases) in &records {
        for alias in aliases {
            // The shared decoder already checked every import.
            let e = &state.exports[alias];
            used.insert(alias);
            expected.push((record, e.kind.short_name(), &e.target_name));
        }
    }
    if let Some(alias) = state.exports.keys().find(|a| !used.contains(a)) {
        return Err(Blocker::new(
            Category::Unsupported,
            Phase::Translate,
            format!("ray export {alias:?} has no executable record"),
        ));
    }
    let mut actual: Vec<_> = t
        .stages
        .iter()
        .map(|s| (&s.record, s.kind.short_name(), &s.entry))
        .collect();
    expected.sort();
    actual.sort();
    if actual != expected || !t.layout.identifiers.keys().eq(records.keys()) || t.msl.is_empty() {
        return Err(Blocker::new(
            Category::Error,
            Phase::Translate,
            "incomplete native ray translation",
        ));
    }
    Ok(records)
}

pub(super) fn validate(
    row: &mut Recipe,
    state: &RayStateRecipe,
    desc: StateObjectDesc,
    validator: &mut Validator,
) -> Result<(), Blocker> {
    row.translation = Check::Failed;
    let key = row.portable_recipe_key;
    let base = CompileOptions {
        ray_tracing: Some(desc.ray_tracing_config()),
        ..Default::default()
    };
    row.ray_state.as_mut().unwrap().mixed_dispatch_key = validator
        .mixed
        .as_ref()
        .map(|fp| Key(ray_dispatch_key(key.0, fp, &base)));
    let pipeline = native::pipeline(&desc).map_err(|e| Blocker::compiler(Phase::Preflight, e))?;
    let t = ray::translate(&pipeline).map_err(|e: native_dxil::Error| {
        let category = if e.is_unsupported() {
            Category::Unsupported
        } else {
            Category::Invalid
        };
        Blocker::new(category, Phase::Translate, e.to_string())
    })?;
    let link = NativeLink {
        layout_key: Key(t.layout.key),
        records: records(state, &t)?,
        producer: ShaderProducer::NativeDxil.as_str(),
        metal_entry: ray::ENTRY,
        msl_hash: Key(hash128(t.msl.as_bytes())),
        artifact_key: None,
        metallib_hash: None,
    };
    row.ray_state.as_mut().unwrap().native = Some(link);
    let Some(p) = validator.begin_build(row)? else {
        return Ok(());
    };
    let Dispatch::Native { shader, layout } = p
        .compile_ray_dispatch(key.0, &base, || Ok(pipeline))
        .map_err(|e| Blocker::compiler(Phase::Metallib, e))?
    else {
        return Err(Blocker::new(
            Category::Error,
            Phase::Metallib,
            "reference ray dispatch",
        ));
    };
    if layout != t.layout
        || shader.key != ray_dispatch_key(key.0, p.converter_fingerprint(), &base)
        || shader.producer != ShaderProducer::NativeDxil
        || shader.stage != ShaderStage::Compute
        || shader.function_name != ray::ENTRY
        || !shader.metallib.starts_with(b"MTLB")
    {
        return Err(Blocker::new(
            Category::Error,
            Phase::Metallib,
            "unexpected native ray artifact or identifier layout",
        ));
    }
    let link = row.ray_state.as_mut().unwrap().native.as_mut().unwrap();
    link.artifact_key = Some(Key(shader.key));
    link.metallib_hash = Some(Key(hash128(&shader.metallib)));
    if !validator.begin_link(row)? {
        return Ok(());
    }

    // DXR uses PipelineCache directly, outside raster/compute lifecycle
    // tracing. The scanner is serial and isolated. Require exactly one new
    // device build during this StateObject::new call and compare its result.
    let cache = pso_cache().map_err(link_error)?;
    let before = cache.stats();
    let device_key = objc2::rc::autoreleasepool(|_| {
        let object = run_cache_only(|| StateObject::new(desc)).map_err(link_error)?;
        let linked = object
            .pipeline
            .as_ref()
            .ok_or_else(|| link_error("missing ray pipeline"))?;
        let actual = linked
            .native_shader()
            .ok_or_else(|| link_error("missing native ray shader"))?;
        if linked.recipe_key != key.0
            || linked.compiler_fingerprint != p.converter_fingerprint()
            || linked.producer != ShaderProducer::NativeDxil.as_str()
            || linked.shader_keys != [shader.key]
            || linked.libraries.len() != 1
            || linked.vft.is_some()
            || linked.ift.is_some()
            || actual.key != shader.key
            || actual.producer != shader.producer
            || actual.metallib != shader.metallib
            || actual.function_name != ray::ENTRY
            || object.identifiers != native::identifiers(layout)
        {
            return Err(link_error(
                "renderer linked a different ray state, artifact or identifier layout",
            ));
        }
        Ok(Key(linked.cache_key))
    })?;
    validator.record_direct_build(
        row,
        device_key,
        before,
        cache.stats(),
        "state_object_and_device_build_counter",
    )
}
