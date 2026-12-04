//! Original SM1–3 functions use stage-local registers and no D3D12 root.
//! Share the request key and recorded metadata with prewarm and the renderer.

use super::*;
use crate::{native::NativeBindings, native_sm13 as sm};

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
    let mut compiler = stage::Compiler::new(supplied, target, read_only)?;
    let optimize = opts.shader.optimize;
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
    let mut translated_bindings = None;
    let mut namespace = None;
    let (action, product, toolchain) = if opts.msl_only {
        let t = translation
            .as_ref()
            .ok_or_else(|| invalid("cache-only mode cannot translate SM1–3"))?;
        let meta = t.metadata(bytes, optimize);
        let reflection = meta.reflection();
        translated_bindings = Some(NativeBindings::Sm13(Box::new(meta)));
        (
            OfflineAction::Translate,
            ShaderProduct::Source {
                producer: ShaderProducer::NativeSm13,
                reflection,
            },
            None,
        )
    } else {
        let (action, lib) = compiler.build(
            |pipe| pipe.compile_sm13(bytes, stage, optimize),
            |tools| sm::compile_offline(bytes, optimize, tools),
        )?;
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
        namespace = Some(build.namespace.clone());
        let toolchain = Some(build.toolchain.clone());
        (action, ShaderProduct::Library(lib), toolchain)
    };
    Ok(OfflineShader {
        source_format: Format::D3dTokensSm1_3,
        source_entry: None,
        action,
        product,
        msl_source: translation.map(|t| t.msl),
        translated_bindings,
        direct: Some(DirectDetails {
            policy: compiler.policy,
            backend: compiler.backend,
            namespace,
            min_gpu_family: None,
            root_origin: "not-applicable",
            root: None,
            overrides_embedded: false,
            fallback: None,
        }),
        toolchain,
        requested_target: compiler.target,
    })
}
