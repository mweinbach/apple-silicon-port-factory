//! Original SM1–3 functions use stage-local registers and no D3D12 root.
//! Share the request key and recorded metadata with prewarm and the renderer.

use super::*;
use crate::{native::NativeBindings, native_sm13 as sm, CacheConfig, CompilerPolicy};

pub(super) fn process(
    bytes: &[u8],
    opts: &OfflineOptions<'_>,
    supplied: Option<&ShaderPipeline>,
    target: Option<MetalTarget>,
    read_only: bool,
) -> Result<OfflineShader, Error> {
    let stage = sm::detect(bytes)
        .ok_or_else(|| invalid("missing SM1–3 version"))?
        .stage;
    if let Some(expected) = opts.shader.stage {
        if expected != stage {
            return Err(Error::StageMismatch {
                expected,
                actual: stage,
            });
        }
    }
    let policy = match supplied {
        Some(p) => p.policy(),
        None if std::env::var_os("PORT_SHADER_COMPILER").is_some() => CompilerPolicy::from_env()?,
        None => CompilerPolicy::Native,
    };
    if policy == CompilerPolicy::Msc {
        return Err(Error::Unsupported(
            "SM1–3 uses the native compiler. Select --compiler native".into(),
        ));
    }
    let optimize = opts.shader.optimize;
    let target = match target {
        None if !read_only => Some(native::native_target()?),
        other => other,
    };
    // Give the original token diagnostic even when Metal tools are missing.
    // A cache-only lookup reads the version and hashes the original bytes.
    let translation = if read_only {
        None
    } else {
        let t = sm::translate_with_options(bytes, optimize).map_err(|e| match e.kind {
            sm::ErrorKind::Invalid => invalid(e.to_string()),
            sm::ErrorKind::Unsupported => Error::Unsupported(e.to_string()),
        })?;
        check_selection(&opts.shader, t.entry_point, stage)?;
        Some(t)
    };
    let mut details = DirectDetails {
        policy,
        backend: None,
        namespace: None,
        min_gpu_family: None,
        root_origin: "not-applicable",
        root: None,
        overrides_embedded: false,
        bindings: None,
        fallback: None,
    };
    let (action, product, toolchain) = if opts.msl_only {
        let t = translation
            .as_ref()
            .ok_or_else(|| invalid("cache-only mode cannot translate SM1–3"))?;
        let meta = t.metadata(bytes, optimize);
        let reflection = meta.reflection();
        details.bindings = Some(NativeBindings::Sm13(Box::new(meta)));
        (
            OfflineAction::Translate,
            ShaderProduct::Source {
                producer: ShaderProducer::NativeSm13,
                reflection,
            },
            None,
        )
    } else {
        let (action, lib) = if !read_only && target != Some(native::native_target()?) {
            // A Rust caller can select a one-off SDK without mutating process
            // settings. Never use it to populate a different pipeline's cache.
            if supplied.is_some()
                || policy != CompilerPolicy::Native
                || BackendKind::from_env() == Some(BackendKind::Helper)
            {
                return Err(invalid(
                    "SM1–3 pipeline target differs from PORT_SHADER_TARGET",
                ));
            }
            let tools = MetalToolchain::discover(target.expect("build target"))?;
            (
                OfflineAction::Compile,
                sm::compile_offline(bytes, optimize, &tools)?,
            )
        } else {
            let opened;
            let pipe = if let Some(p) = supplied {
                p
            } else {
                let config = CacheConfig::from_env();
                opened = if read_only {
                    // Allow the sealed namespace to identify a mixed build.
                    ShaderPipeline::with_backend(config, BackendKind::CacheOnly)?
                } else {
                    let kind = BackendKind::from_env().unwrap_or(BackendKind::InProcess);
                    ShaderPipeline::with_policy(config, kind, policy)?
                };
                &opened
            };
            details.policy = pipe.policy();
            details.backend = Some(pipe.backend());
            let compile = || pipe.compile_sm13(bytes, stage, optimize);
            let lib = if read_only {
                cache::run_cache_only(compile)?
            } else {
                compile()?
            };
            (
                pipeline_action(pipe, supplied.is_some(), read_only),
                (*lib).clone(),
            )
        };
        check_selection(&opts.shader, &lib.function_name, lib.stage)?;
        let meta = lib.sm13_metadata()?;
        if translation
            .as_ref()
            .is_some_and(|t| t.stage_key(bytes) != meta.stage_key)
        {
            return Err(invalid(
                "SM1–3 translation disagrees with the pipeline artifact",
            ));
        }
        let build = meta
            .build
            .as_ref()
            .ok_or_else(|| invalid("missing SM1–3 build identity"))?;
        details.namespace = Some(build.namespace.clone());
        let toolchain = Some(build.toolchain.clone());
        (action, ShaderProduct::Library(lib), toolchain)
    };
    Ok(OfflineShader {
        source_format: Format::D3dTokensSm1_3,
        source_entry: None,
        action,
        product,
        msl_source: translation.map(|t| t.msl),
        direct: Some(details),
        toolchain,
        requested_target: target,
    })
}
