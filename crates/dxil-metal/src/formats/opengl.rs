//! A single desktop GL stage. Preserve both interfaces: the guest program
//! variables and blocks, and the Metal slots in the Naga reflection.

use super::*;
use crate::{native::NativeBindings, spirv_metal::opengl as gl};

pub(super) fn process(
    source: &str,
    stage: ShaderStage,
    opts: &OfflineOptions<'_>,
    supplied: Option<&ShaderPipeline>,
    target: Option<MetalTarget>,
    read_only: bool,
) -> Result<OfflineShader, Error> {
    check_selection(&opts.shader, "main", stage)?;
    if !matches!(
        stage,
        ShaderStage::Vertex | ShaderStage::Fragment | ShaderStage::Compute
    ) {
        return Err(Error::Unsupported(format!("OpenGL {stage:?} stage")));
    }
    let mut compiler = stage::Compiler::new(supplied, target, read_only)?;
    let optimize = opts.shader.optimize;
    let translation = if read_only {
        None
    } else {
        let msl = compiler.target.expect("OpenGL build target").msl;
        Some(gl::translate(source, stage, optimize, msl)?)
    };
    let msl_source = translation
        .as_ref()
        .map(|t| t.shader.translation().msl_source.clone());
    let mut translated_bindings = None;
    let (action, product) = if opts.msl_only {
        let t = translation.ok_or_else(|| invalid("cache-only mode cannot translate OpenGL"))?;
        translated_bindings = Some(NativeBindings::OpenGl(Box::new(t.metadata)));
        (
            OfflineAction::Translate,
            ShaderProduct::Source {
                producer: ShaderProducer::Naga,
                reflection: t.shader.translation().reflection.clone(),
            },
        )
    } else {
        let (action, lib) = compiler.build(
            |pipe| pipe.compile_opengl(source, stage, optimize),
            |tools| gl::compile_offline(source, stage, optimize, tools),
        )?;
        if let Some(mut t) = translation {
            let recorded = gl::validate_artifact(&lib)?;
            t.metadata.build = recorded.build.clone();
            if &t.metadata != recorded
                || t.shader.translation().metal_function_name != lib.function_name
            {
                return Err(invalid(
                    "OpenGL translation disagrees with the pipeline artifact",
                ));
            }
        }
        (action, ShaderProduct::Library(lib))
    };
    Ok(OfflineShader {
        source_format: Format::GlslSource,
        source_entry: Some("main".into()),
        action,
        product,
        msl_source,
        translated_bindings,
        direct: None,
        // The compiled reflection carries Naga's toolchain string. The typed
        // OpenGL metadata records the matching tools hash and namespace.
        toolchain: None,
        requested_target: compiler.target,
    })
}
