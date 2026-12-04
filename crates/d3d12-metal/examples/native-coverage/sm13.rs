//! Original SM1–3 token pairs have no DXBC wrapper or root signature.
use crate::{
    portable::{self, Source},
    report::{Blocker, Category, Key, Phase, Recipe, Stage},
    requests::Blobs,
    validate::{check_linked, link_error, Validator},
};
use d3d12_metal::metal::sm13::link_prepared;
use dxil_metal::{
    hash::hash128,
    manifest::{ManifestEntry, ManifestKind},
    native_sm13 as sm,
    pso_manifest::{sm13::StageRequest, Sm13Recipe},
    CompiledShader, ShaderPipeline, ShaderProducer, ShaderStage,
};
use std::sync::Arc;

fn translate(
    info: &mut Stage,
    bytes: &[u8],
    expected: ShaderStage,
    optimize: bool,
    mixed: Option<&str>,
) -> Result<sm::Translation, Blocker> {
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
    info.producer = Some(ShaderProducer::NativeSm13.as_str());
    info.metal_entry = Some(t.entry_point.into());
    info.native_stage_key = Some(Key(t.stage_key(bytes)));
    info.msl_hash = Some(Key(hash128(t.msl.as_bytes())));
    Ok(t)
}

fn build(
    pipe: &ShaderPipeline,
    info: &mut Stage,
    source: &Source<'_, sm::Translation>,
    optimize: bool,
) -> Result<Arc<CompiledShader>, Blocker> {
    source.build(pipe, info, |s, fp| {
        let mut meta = s.sm13_metadata()?.clone();
        Ok(meta
            .build
            .take()
            .is_some_and(|b| b.namespace == fp && b.library_hash == hash128(&s.metallib))
            && meta == source.translation.metadata(source.bytes, optimize)
            && s.key == sm::artifact_key(fp, source.bytes, s.stage, optimize))
    })
}

pub fn inspect(
    row: &mut Recipe,
    state: &Sm13Recipe,
    blobs: &Blobs,
    validator: &mut Validator,
) -> Result<(), Blocker> {
    let mut probe = |name, request: StageRequest, expected| {
        let optimize = request.optimize;
        let entry =
            ManifestEntry::portable(ManifestKind::Sm13 { optimize }, request.hash, expected)
                .map_err(|e| Blocker::compiler(Phase::Input, e))?;
        portable::stage(row, blobs, name, entry, |info, bytes| {
            translate(info, bytes, expected, optimize, validator.mixed.as_deref())
        })
    };
    let vs = probe("vs", state.vs, ShaderStage::Vertex);
    let ps = probe("ps", state.ps, ShaderStage::Fragment);
    portable::check_inputs(row)?;
    let (vs, ps) = (vs?, ps?);
    let (v, p) = (&vs.translation, &ps.translation);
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
    let vs = build(pipe, &mut row.stages[0], &vs, state.vs.optimize)?;
    let ps = build(pipe, &mut row.stages[1], &ps, state.ps.optimize)?;
    if !validator.begin_link(row)? {
        return Ok(());
    }
    check_linked(&row.stages, [vs.as_ref(), ps.as_ref()])?;
    validator.link_direct(row, "sm13_pair_and_device_build_counter", |cache| {
        link_prepared(cache, state, &vs, &ps)
            .map(Key)
            .map_err(link_error)
    })
}
