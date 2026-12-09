//! One original shader at a time. Keep the selected importer, the runtime
//! cache policy and the action actually performed separate in build reports.

use super::{
    artifact::metal_entries, decode_aw2s, detect_shader_format, RawShaderConversion,
    ShaderFormatId as Format,
};
use crate::{
    cache,
    hash::{hash128, KeyHasher},
    native,
    spirv_metal::{
        self as spv, MetalTarget, MetalToolchain, MslCompileOptions, ShaderOptions, ShaderSource,
    },
    BackendKind, CompiledShader, Error, ShaderPipeline, ShaderProducer, ShaderReflection,
    ShaderStage, StageInfo,
};
use std::path::Path;

#[path = "direct.rs"]
mod direct;
#[path = "opengl.rs"]
mod opengl;
#[path = "sm13.rs"]
mod sm13;
#[path = "stage.rs"]
mod stage;
pub use direct::{DirectDetails, RootSelection};

/// The two GLSL frontends use different coordinate and resource conventions.
/// Never retry one dialect through the other.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum GlslProfile {
    #[default]
    Vulkan,
    OpenGl,
}

/// `shader.entry_point` and `shader.stage` select a single entry across formats.
/// Ordinary Naga inputs accept the full options. SM1–3 and OpenGL also accept
/// `shader.optimize` and use the stage cache shared with the runtime.
/// For Direct3D containers, pass a pipeline or select one with the normal
/// environment settings. Native pipelines use the target in PORT_SHADER_TARGET.
#[derive(Debug, Clone, Default)]
pub struct OfflineOptions<'a> {
    pub shader: ShaderOptions,
    pub root: RootSelection<'a>,
    pub glsl: GlslProfile,
    /// Stop at actual generated MSL, without opening a compiler, helper or GPU library.
    pub msl_only: bool,
    /// None retains legacy macOS tool defaults for MSL and Naga unless
    /// PORT_SHADER_TARGET is set. Native emitters always use explicit safe math.
    pub target: Option<MetalTarget>,
    /// Preserve the original SPIR-V/WGSL first-entry and unchecked-index defaults.
    pub legacy_naga: bool,
}

impl OfflineOptions<'_> {
    pub fn legacy(entry: Option<&str>) -> Self {
        Self {
            shader: ShaderOptions {
                entry_point: entry.map(str::to_owned),
                ..Default::default()
            },
            legacy_naga: true,
            ..Default::default()
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OfflineAction {
    Translate,
    Compile,
    CacheHit,
    /// A shared pipeline can serve a hit or run a compiler concurrently.
    Pipeline,
    Extract,
    Copy,
}

impl OfflineAction {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Translate => "translate",
            Self::Compile => "compile",
            Self::CacheHit => "cache-hit",
            Self::Pipeline => "pipeline",
            Self::Extract => "extract",
            Self::Copy => "copy",
        }
    }
}

#[derive(Debug, Clone)]
pub enum ShaderProduct {
    Source {
        producer: ShaderProducer,
        reflection: ShaderReflection,
    },
    Library(CompiledShader),
}

#[derive(Debug, Clone)]
pub struct OfflineShader {
    pub source_format: Format,
    pub source_entry: Option<String>,
    pub action: OfflineAction,
    pub product: ShaderProduct,
    /// Absent for MSC, cache-only reads and precompiled inputs.
    pub msl_source: Option<String>,
    /// Additional source facts recovered by the importer. Use
    /// [Self::native_bindings] to include stored cache contracts.
    pub translated_bindings: Option<native::NativeBindings>,
    pub direct: Option<DirectDetails>,
    /// Identity returned by the Apple tools when invoked directly.
    /// For Direct3D pipelines use the exact namespace in `direct`.
    pub toolchain: Option<String>,
    pub requested_target: Option<MetalTarget>,
}

impl OfflineShader {
    pub fn compiled(&self) -> Option<&CompiledShader> {
        match &self.product {
            ShaderProduct::Library(lib) => Some(lib),
            ShaderProduct::Source { .. } => None,
        }
    }

    pub fn producer(&self) -> ShaderProducer {
        match &self.product {
            ShaderProduct::Library(lib) => lib.producer,
            ShaderProduct::Source { producer, .. } => *producer,
        }
    }

    pub fn reflection(&self) -> &ShaderReflection {
        match &self.product {
            ShaderProduct::Library(lib) => &lib.reflection,
            ShaderProduct::Source { reflection, .. } => reflection,
        }
    }

    pub fn native_bindings(&self) -> Option<&native::NativeBindings> {
        self.translated_bindings
            .as_ref()
            .or_else(|| self.compiled()?.native_bindings.as_ref())
    }

    pub fn into_conversion(self) -> Result<RawShaderConversion, Error> {
        let ShaderProduct::Library(compiled) = self.product else {
            return Err(invalid("MSL-only translation did not build a library"));
        };
        Ok(RawShaderConversion {
            source_format: self.source_format,
            pipeline_used: format!("{} ({})", self.action.as_str(), compiled.producer.as_str()),
            compiled,
            msl_source: self.msl_source,
        })
    }
}

fn invalid(s: impl Into<String>) -> Error {
    Error::InvalidInput(s.into())
}

/// Whether an offline request must avoid translation, tool discovery and compilation.
pub fn cache_only(pipeline: Option<&ShaderPipeline>) -> bool {
    cache::source_compilation_disabled()
        || pipeline.is_some_and(|p| p.backend() == BackendKind::CacheOnly)
}

fn pipeline_action(pipe: &ShaderPipeline, shared: bool, read_only: bool) -> OfflineAction {
    if read_only {
        OfflineAction::CacheHit
    } else if shared {
        OfflineAction::Pipeline
    } else if pipe.stats().compiles == 0 {
        OfflineAction::CacheHit
    } else {
        OfflineAction::Compile
    }
}

/// Resolve an offline Vulkan-style GLSL stage from its file extension.
pub fn glsl_stage(path: Option<&Path>) -> Option<ShaderStage> {
    match path?.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "vert" => Some(ShaderStage::Vertex),
        "frag" => Some(ShaderStage::Fragment),
        "comp" => Some(ShaderStage::Compute),
        _ => None,
    }
}

fn text(bytes: &[u8]) -> Result<&str, Error> {
    std::str::from_utf8(bytes).map_err(|e| invalid(format!("expected UTF-8 source: {e}")))
}

fn check_selection(opts: &ShaderOptions, entry: &str, stage: ShaderStage) -> Result<(), Error> {
    if let Some(expected) = opts.stage {
        if expected != stage {
            return Err(Error::StageMismatch {
                expected,
                actual: stage,
            });
        }
    }
    if let Some(want) = &opts.entry_point {
        if want != entry {
            return Err(invalid(format!(
                "requested entry {want:?}, available entry {entry:?}"
            )));
        }
    }
    Ok(())
}

fn check_options(format: Format, opts: &OfflineOptions<'_>) -> Result<(), Error> {
    let s = &opts.shader;
    if s.entry_point
        .as_ref()
        .is_some_and(|e| e.is_empty() || e.contains('\0'))
    {
        return Err(invalid("expected a nonempty entry name without NUL"));
    }
    if !matches!(
        format,
        Format::DxbcDxilSm6 | Format::DxbcFxcSm4_5 | Format::DxilRawBitcode
    ) && !matches!(opts.root, RootSelection::Auto)
    {
        return Err(invalid("root signatures apply only to DXIL and SM4/5 DXBC"));
    }
    let defaults = ShaderOptions::default();
    let custom = !s.constants.is_empty()
        || s.bindings != defaults.bindings
        || s.flip_spirv_y
        || s.point_size
        || s.bounds != defaults.bounds
        || s.limits != defaults.limits
        || s.capabilities != defaults.capabilities;
    if opts.glsl == GlslProfile::OpenGl {
        if format != Format::GlslSource {
            return Err(invalid("the OpenGL profile requires GLSL source"));
        }
        if custom || opts.legacy_naga {
            return Err(invalid(
                "OpenGL uses its own bindings and coordinates. Only stage, entry and optimization are selectable",
            ));
        }
    } else if matches!(
        format,
        Format::VulkanSpirvBinary | Format::WgslSource | Format::GlslSource
    ) {
        if opts.legacy_naga
            && format != Format::GlslSource
            && (custom || !s.optimize || s.stage.is_some())
        {
            return Err(invalid(
                "legacy SPIR-V/WGSL layout only accepts an entry name",
            ));
        }
    } else {
        if custom {
            return Err(invalid("Naga options require SPIR-V, WGSL or GLSL input"));
        }
        if !s.optimize && format != Format::D3dTokensSm1_3 {
            return Err(invalid(
                "disabling optional passes is supported for Naga and SM1–3",
            ));
        }
    }
    Ok(())
}

/// Translate a single original shader or read an existing library. No format
/// fallback, entry renaming, synthetic library or retry with another signature.
/// For exact extraction of an old cache record keep the caller's input bytes.
pub fn process_shader(
    path: Option<&Path>,
    bytes: &[u8],
    opts: &OfflineOptions<'_>,
    pipeline: Option<&ShaderPipeline>,
) -> Result<OfflineShader, Error> {
    let format = detect_shader_format(path, bytes);
    check_options(format, opts)?;
    if matches!(format, Format::MetalMetallib | Format::TranslatorAw2sCache) {
        if opts.target.is_some() || opts.msl_only {
            return Err(invalid(
                "a compiled input cannot be retargeted or recovered as MSL",
            ));
        }
        let (action, lib) = if format == Format::TranslatorAw2sCache {
            let lib = decode_aw2s(bytes)?;
            check_selection(&opts.shader, &lib.function_name, lib.stage)?;
            (OfflineAction::Extract, lib)
        } else {
            let reflection = metal_entry(bytes, &opts.shader)?;
            (
                OfflineAction::Copy,
                library(
                    ShaderProducer::Metallib,
                    reflection,
                    bytes.to_vec(),
                    hash128(bytes),
                ),
            )
        };
        return Ok(OfflineShader {
            source_format: format,
            source_entry: None,
            action,
            product: ShaderProduct::Library(lib),
            msl_source: None,
            translated_bindings: None,
            direct: None,
            toolchain: None,
            requested_target: None,
        });
    }

    let supports_lookup = opts.glsl == GlslProfile::OpenGl
        || matches!(
            format,
            Format::DxbcDxilSm6
                | Format::DxbcFxcSm4_5
                | Format::DxilRawBitcode
                | Format::D3dTokensSm1_3
        );
    let read_only = cache_only(pipeline);
    if read_only && (!supports_lookup || opts.msl_only) {
        return Err(Error::Load("cache-only mode forbids offline translation and compilation. Supply an existing .aw2s or .metallib".into()));
    }
    let target = match opts.target {
        Some(t) => Some(t),
        // A sealed cache may run on a host with unrelated build settings.
        // Only an explicit lookup target constrains the recorded deployment.
        None if std::env::var_os("PORT_SHADER_TARGET").is_some() && !read_only => {
            Some(native::native_target()?)
        }
        None => None,
    };
    let output = match format {
        Format::DxbcDxilSm6 | Format::DxbcFxcSm4_5 | Format::DxilRawBitcode => {
            direct::process(format, bytes, opts, pipeline, target)?
        }
        Format::D3dTokensSm1_3 => sm13::process(bytes, opts, pipeline, target, read_only)?,
        Format::GlslSource if opts.glsl == GlslProfile::OpenGl => {
            let stage = glsl_input_stage(path, &opts.shader)?;
            opengl::process(text(bytes)?, stage, opts, pipeline, target, read_only)?
        }
        Format::VulkanSpirvBinary | Format::WgslSource | Format::GlslSource => {
            naga_shader(format, path, bytes, opts, pipeline, target)?
        }
        Format::MetalMslSource => {
            if opts.msl_only {
                return Err(invalid("input is already MSL. Supply --out to compile it"));
            }
            let source = text(bytes)?;
            let tools = tools(target)?;
            let bytes = tools.compile(source)?;
            let reflection = metal_entry(&bytes, &opts.shader)?;
            let key = KeyHasher::new("port-factory/msl-entry/v1")
                .u128(tools.key(source))
                .bytes(reflection.function_name.as_bytes())
                .u32(reflection.stage.to_raw())
                .finish();
            OfflineShader {
                source_format: format,
                source_entry: Some(reflection.function_name.clone()),
                action: OfflineAction::Compile,
                product: ShaderProduct::Library(library(
                    ShaderProducer::Msl,
                    reflection,
                    bytes,
                    key,
                )),
                msl_source: Some(source.to_owned()),
                translated_bindings: None,
                direct: None,
                toolchain: Some(tools.identity().to_owned()),
                requested_target: target,
            }
        }
        other => {
            return Err(Error::Unsupported(format!(
                "{} cannot be compiled as a single shader. {}",
                other.code(),
                other.spec().native_metal_pipeline
            )))
        }
    };
    if let Some(lib) = output.compiled() {
        super::artifact::verify_library(lib)?;
    }
    if let (Some(t), Some(lib)) = (output.requested_target, output.compiled()) {
        t.check_deployment(&lib.metallib)?;
    }
    Ok(output)
}

fn tools(target: Option<MetalTarget>) -> Result<MetalToolchain, Error> {
    match target {
        Some(t) => MetalToolchain::discover(t),
        None => MetalToolchain::discover_legacy(MslCompileOptions::from_env()),
    }
}

fn library(
    producer: ShaderProducer,
    reflection: ShaderReflection,
    metallib: Vec<u8>,
    key: u128,
) -> CompiledShader {
    CompiledShader {
        producer,
        native_bindings: None,
        stage: reflection.stage,
        function_name: reflection.function_name.clone(),
        reflection,
        metallib,
        key,
    }
}

fn metal_entry(bytes: &[u8], opts: &ShaderOptions) -> Result<ShaderReflection, Error> {
    let entries = metal_entries(bytes)?;
    let mut matched = entries.iter().filter(|e| {
        opts.entry_point.as_ref().is_none_or(|s| *s == e.name)
            && opts.stage.is_none_or(|stage| e.stage() == Some(stage))
    });
    let first = matched.next();
    let Some(entry) = first.filter(|_| matched.next().is_none()) else {
        let available = entries
            .iter()
            .map(|e| format!("{} ({})", e.name, e.description()))
            .collect::<Vec<_>>();
        return Err(invalid(format!(
            "select exactly one Metal function with --entry or --stage. Available: {}",
            available.join(", ")
        )));
    };
    let stage = entry
        .stage()
        .ok_or_else(|| Error::Unsupported(format!("{} has {}", entry.name, entry.description())))?;
    // These fields describe the public export only. The report explicitly
    // marks resources and function constants as unavailable for raw MSL/MTLB.
    Ok(ShaderReflection {
        stage,
        function_name: entry.name.clone(),
        resources: vec![],
        needs_function_constants: false,
        function_constants: vec![],
        info: StageInfo::None,
        json: String::new(),
    })
}

fn glsl_input_stage(path: Option<&Path>, options: &ShaderOptions) -> Result<ShaderStage, Error> {
    options.stage.or_else(|| glsl_stage(path)).ok_or_else(|| {
        invalid("GLSL requires --stage vertex, fragment or compute (or .vert, .frag, .comp)")
    })
}

fn naga_shader(
    format: Format,
    path: Option<&Path>,
    bytes: &[u8],
    opts: &OfflineOptions<'_>,
    pipeline: Option<&ShaderPipeline>,
    target: Option<MetalTarget>,
) -> Result<OfflineShader, Error> {
    let options = &opts.shader;
    let source = match format {
        Format::VulkanSpirvBinary => ShaderSource::Spirv(bytes),
        Format::WgslSource => ShaderSource::Wgsl(text(bytes)?),
        Format::GlslSource => ShaderSource::Glsl {
            source: text(bytes)?,
            stage: glsl_input_stage(path, options)?,
        },
        _ => unreachable!(),
    };
    let tools = (!opts.msl_only).then(|| tools(target)).transpose()?;
    let msl = tools
        .as_ref()
        .map(MetalToolchain::msl_options)
        .or_else(|| target.map(|t| t.msl))
        .unwrap_or_else(MslCompileOptions::from_env);
    let translated = if opts.legacy_naga && format != Format::GlslSource {
        spv::translate_legacy(source, options.entry_point.as_deref(), msl)?
    } else {
        spv::translate(source, options, msl)?
    };
    let tr = translated.translation();
    let (action, product) = match (&tools, pipeline) {
        (None, _) => (
            OfflineAction::Translate,
            ShaderProduct::Source {
                producer: ShaderProducer::Naga,
                reflection: tr.reflection.clone(),
            },
        ),
        (Some(t), Some(p)) => (
            OfflineAction::Pipeline,
            ShaderProduct::Library((*translated.compile_cached(p.cache(), t)?).clone()),
        ),
        (Some(t), None) => (
            OfflineAction::Compile,
            ShaderProduct::Library(translated.compile(t)?),
        ),
    };
    Ok(OfflineShader {
        source_format: format,
        source_entry: Some(tr.entry_point_name.clone()),
        action,
        product,
        msl_source: Some(tr.msl_source.clone()),
        translated_bindings: None,
        direct: None,
        toolchain: tools.map(|t| t.identity().to_owned()),
        requested_target: target,
    })
}
