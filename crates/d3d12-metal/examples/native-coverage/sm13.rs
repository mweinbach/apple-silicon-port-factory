//! Original SM1–3 token pairs have no DXBC wrapper or root signature.
//! The standalone stage identity includes the recorded optimization switch.
use crate::{
    report::{Blocker, Category, Check, Key, Phase, Recipe, Stage},
    requests::{blob, Blobs},
    validate::{check_linked, link_error, Validator},
};
use d3d12_metal::metal::{pipeline::pso_cache, sm13::link_prepared};
use dxil_metal::{
    cache::run_cache_only,
    hash::hash128,
    manifest::{ManifestEntry, ManifestKind},
    native_sm13 as sm,
    pso_manifest::{sm13::StageRequest, Sm13Recipe},
    CompiledShader, ShaderPipeline, ShaderProducer, ShaderStage,
};
use std::sync::Arc;

struct Source<'a> {
    bytes: &'a [u8],
    request: ManifestEntry,
    optimize: bool,
    translation: sm::Translation,
}

fn stage<'a>(
    info: &mut Stage,
    request: StageRequest,
    expected: ShaderStage,
    blobs: &'a Blobs,
    mixed: Option<&str>,
) -> Result<Source<'a>, Blocker> {
    let optimize = request.optimize;
    info.optimize = Some(optimize);
    let entry = ManifestEntry::portable(ManifestKind::Sm13 { optimize }, request.hash, expected)
        .map_err(|e| Blocker::compiler(Phase::Input, e))?;
    info.request_key = Some(Key(entry.key));
    let bytes = blob(blobs, request.hash)?;
    info.mixed_stage_key = mixed.map(|fp| Key(sm::artifact_key(fp, bytes, expected, optimize)));
    if let Some(v) = sm::detect(bytes) {
        info.profile = Some(v.to_string());
        if v.stage != expected {
            return Err(Blocker::new(
                Category::Invalid,
                Phase::Input,
                "SM1–3 token profile does not match recipe stage",
            ));
        }
    }
    let t = sm::translate_with_options(bytes, optimize).map_err(|e| match e.kind {
        sm::ErrorKind::Invalid => Blocker::new(Category::Invalid, Phase::Input, e.to_string()),
        sm::ErrorKind::Unsupported => {
            Blocker::new(Category::Unsupported, Phase::Translate, e.to_string())
        }
    })?;
    if t.msl.is_empty() || t.entry_point.is_empty() {
        return Err(Blocker::new(
            Category::Error,
            Phase::Translate,
            "missing native SM1–3 entry",
        ));
    }
    info.expected_stage = Some(expected);
    info.producer = Some(ShaderProducer::NativeSm13.as_str());
    info.metal_entry = Some(t.entry_point.into());
    info.native_stage_key = Some(Key(t.stage_key(bytes)));
    info.msl_hash = Some(Key(hash128(t.msl.as_bytes())));
    Ok(Source {
        bytes,
        request: entry,
        optimize,
        translation: t,
    })
}

fn build(
    p: &ShaderPipeline,
    info: &mut Stage,
    source: &Source<'_>,
) -> Result<Arc<CompiledShader>, Blocker> {
    let fail = |e| Blocker::compiler(Phase::Metallib, e).at(info.stage);
    let (bytes, optimize, t) = (source.bytes, source.optimize, &source.translation);
    let s = source.request.compile_portable(p, bytes).map_err(fail)?;
    let mut metadata = s.sm13_metadata().map_err(fail)?.clone();
    let fp = p.converter_fingerprint();
    let hash = hash128(&s.metallib);
    if !s.metallib.starts_with(b"MTLB")
        || metadata
            .build
            .take()
            .is_none_or(|b| b.namespace != fp || b.library_hash != hash)
        || metadata != t.metadata(bytes, optimize)
        || s.key != sm::artifact_key(fp, bytes, t.version.stage, optimize)
        || s.function_name != t.entry_point
        || s.stage != t.version.stage
        || s.reflection.stage != s.stage
        || s.reflection.function_name != s.function_name
    {
        return Err(Blocker::new(
            Category::Error,
            Phase::Metallib,
            "SM1–3 library differs from translated request",
        )
        .at(info.stage));
    }
    info.artifact_key = Some(Key(s.key));
    info.metallib_hash = Some(Key(hash));
    Ok(s)
}

pub fn inspect(
    row: &mut Recipe,
    state: &Sm13Recipe,
    blobs: &Blobs,
    validator: &mut Validator,
) -> Result<(), Blocker> {
    row.renderer_recipe_key = Some(row.portable_recipe_key);
    let mut probe = |name, request: StageRequest, expected| {
        let mut info = Stage::new(name, Key(request.hash));
        let result = stage(
            &mut info,
            request,
            expected,
            blobs,
            validator.mixed.as_deref(),
        );
        info.blocker = result.as_ref().err().cloned().map(|b| b.at(name));
        row.stages.push(info);
        result
    };
    let vs = probe("vs", state.vs, ShaderStage::Vertex);
    let ps = probe("ps", state.ps, ShaderStage::Fragment);
    row.group_key = row.stage_group_key();
    if let Some(b) = row.first_failure() {
        row.inputs_verified = b.phase != Phase::Input;
        if row.inputs_verified {
            row.translation = Check::Failed;
        }
        return Err(b);
    }
    let (vs, ps) = (vs?, ps?);
    let (v, p) = (&vs.translation, &ps.translation);
    row.inputs_verified = true;
    row.translation = Check::Failed;
    state.validate(v, p).map_err(|detail| {
        // The codec already validated fixed state. Bad linkage or a missing
        // input register is invalid. Draw limits include output and sampler shape.
        let invalid = sm::validate_link(v, p).is_err()
            || !state
                .attributes
                .iter()
                .map(|a| sm::Register::Input(a.register))
                .eq(v.inputs.iter().map(|i| i.register));
        Blocker::new(
            if invalid {
                Category::Invalid
            } else {
                Category::Unsupported
            },
            Phase::Preflight,
            detail,
        )
    })?;

    let Some(pipe) = validator.begin_build(row)? else {
        return Ok(());
    };
    let vs = build(pipe, &mut row.stages[0], &vs)?;
    let ps = build(pipe, &mut row.stages[1], &ps)?;
    if !validator.begin_link(row)? {
        return Ok(());
    }
    check_linked(&row.stages, [vs.as_ref(), ps.as_ref()])?;
    let cache = pso_cache().map_err(link_error)?;
    let before = cache.stats();
    let key =
        objc2::rc::autoreleasepool(|_| run_cache_only(|| link_prepared(cache, state, &vs, &ps)))
            .map_err(link_error)?;
    validator.record_direct_build(
        row,
        Key(key),
        before,
        cache.stats(),
        "sm13_pair_and_device_build_counter",
    )
}
