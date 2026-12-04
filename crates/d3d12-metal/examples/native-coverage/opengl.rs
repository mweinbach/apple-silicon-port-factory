//! Original OpenGL GLSL enters the guest ABI directly. Only the typed OpenGL
//! Naga producer is eligible here, with one complete vertex/fragment or compute program.
use crate::{
    portable,
    report::{Blocker, Category, Key, Phase, Recipe, Stage},
    requests::Blobs,
    validate::{link_error, Validator},
};
use d3d12_metal::metal::opengl::{pipeline_key, Program};
use dxil_metal::{
    hash::hash128, manifest::ManifestKind, native::native_target, pso_manifest::OpenGlRecipe,
    spirv_metal::opengl as gl, Error, ShaderProducer, ShaderStage,
};

// Display only. The shared translator owns version recognition and all
// diagnostics. Do not mistake a directive inside a comment for the profile.
fn profile(source: &str) -> Option<String> {
    fn skip(mut s: &str) -> Option<&str> {
        loop {
            s = s.trim_start();
            if let Some(t) = s.strip_prefix("//") {
                s = t.split_once('\n')?.1;
            } else if let Some(t) = s.strip_prefix("/*") {
                s = t.split_once("*/")?.1;
            } else {
                return Some(s);
            }
        }
    }
    let directive = skip(skip(source)?.strip_prefix('#')?)?;
    let digits = skip(directive.strip_prefix("version")?)?
        .split(|c: char| !c.is_ascii_digit())
        .next()?;
    Some(format!("glsl_{}", digits.parse::<u32>().ok()?))
}

fn translate(
    info: &mut Stage,
    bytes: &[u8],
    expected: ShaderStage,
    optimize: bool,
    mixed: Option<&str>,
) -> Result<gl::StageMetadata, Blocker> {
    let source = std::str::from_utf8(bytes)
        .map_err(|e| Blocker::new(Category::Invalid, Phase::Input, e.to_string()))?;
    info.source_entry = Some("main".into());
    info.profile = profile(source);
    info.native_stage_key = Some(Key(gl::stage_key("", source, expected, optimize)));
    info.mixed_stage_key = mixed.map(|fp| Key(gl::stage_key(fp, source, expected, optimize)));
    let msl = native_target()
        .map_err(|e| Blocker::new(Category::Error, Phase::Translate, e.to_string()))?
        .msl;
    let t = gl::translate(source, expected, optimize, msl).map_err(|e| {
        let phase = if matches!(e, Error::InvalidInput(_)) {
            Phase::Input
        } else {
            Phase::Translate
        };
        Blocker::compiler(phase, e)
    })?;
    let out = t.shader.translation();
    if out.stage != expected
        || out.metal_function_name.is_empty()
        || out.msl_source.is_empty()
        || t.metadata.original_hash != info.shader_hash.0
        || t.metadata.optimize != optimize
        || t.metadata.build.is_some()
    {
        return Err(Blocker::new(
            Category::Error,
            Phase::Translate,
            "inconsistent OpenGL translation",
        ));
    }
    info.producer = Some(ShaderProducer::Naga.as_str());
    info.metal_entry = Some(out.metal_function_name.clone());
    info.msl_hash = Some(Key(hash128(out.msl_source.as_bytes())));
    Ok(t.metadata)
}

pub fn inspect(
    row: &mut Recipe,
    state: &OpenGlRecipe,
    blobs: &Blobs,
    validator: &mut Validator,
) -> Result<(), Blocker> {
    let mut sources = vec![];
    for request in state.entries() {
        let (Some(expected), ManifestKind::OpenGl { optimize }) =
            (request.expected_stage, &request.kind)
        else {
            return Err(Blocker::new(
                Category::Error,
                Phase::Input,
                "unexpected OpenGL request",
            ));
        };
        let optimize = *optimize;
        let name = match expected {
            ShaderStage::Compute => "cs",
            ShaderStage::Vertex => "vs",
            ShaderStage::Fragment => "fs",
            _ => {
                return Err(Blocker::new(
                    Category::Unsupported,
                    Phase::Input,
                    "unknown OpenGL stage",
                ))
            }
        };
        let source = portable::stage(row, blobs, name, request, |info, bytes| {
            translate(info, bytes, expected, optimize, validator.mixed.as_deref())
        });
        sources.push(source.map(|s| (expected, s)));
    }
    portable::check_inputs(row)?;
    let sources: Vec<_> = sources.into_iter().collect::<Result<_, _>>()?;
    let meta: Vec<_> = sources
        .iter()
        .map(|(stage, s)| (*stage, &s.translation))
        .collect();
    // The recipe also checks the source and optimization switches. Recover
    // the typed diagnostic from its shared interface check on rejection.
    let layout = state
        .preflight(&meta)
        .map_err(|detail| match gl::link_metadata(&meta) {
            Err(e) => Blocker::compiler(Phase::Preflight, e),
            Ok(_) => Blocker::new(Category::Error, Phase::Preflight, detail),
        })?;
    let Some(pipe) = validator.begin_build(row)? else {
        return Ok(());
    };
    let mut libraries = vec![];
    for (info, (_, source)) in row.stages.iter_mut().zip(&sources) {
        libraries.push(source.build(pipe, info, |s, fp| {
            let mut meta = gl::validate_artifact(s)?.clone();
            Ok(meta.build.take().is_some_and(|b| b.namespace == fp)
                && meta == source.translation
                && s.key == gl::request_key(fp, meta.original_hash, s.stage, meta.optimize))
        })?);
    }
    let stages: Vec<_> = libraries.iter().map(AsRef::as_ref).collect();
    let prepared = state
        .validate_prepared(&stages)
        .map_err(|e| Blocker::new(Category::Error, Phase::Metallib, e))?;
    if prepared != layout {
        return Err(Blocker::new(
            Category::Error,
            Phase::Metallib,
            "OpenGL interface changed after compilation",
        ));
    }
    if !validator.begin_link(row)? {
        return Ok(());
    }
    validator.link_direct(row, "opengl_program_and_device_build_counter", |cache| {
        let program = Program::link_prepared(cache, state, &stages).map_err(link_error)?;
        let actual = program.stages();
        let expected: Vec<_> = stages
            .iter()
            .map(|s| gl::metadata(s))
            .collect::<Result<_, _>>()
            .map_err(|e| link_error(e.to_string()))?;
        if program.layout() != &layout
            || !actual.eq(expected)
            || program.local_size().is_some() != state.is_compute()
        {
            return Err(link_error("renderer linked a different OpenGL program"));
        }
        Ok(Key(pipeline_key(&stages)))
    })
}
