//! Portable SM1–3 stages. The request key is computable before importing any
//! tokens. The stage key describes the lowering actually built, including the
//! emitted MSL. Only the build host needs that source.
use super::{translate_with_options, ErrorKind, Translation, ABI_VERSION};
use crate::{
    hash::{hash128, KeyHasher},
    native::{self, NativeBindings},
    spirv_metal::{MetalTarget, MetalToolchain},
    CompiledShader, CompilerPolicy, Error, ShaderProducer, ShaderReflection, ShaderStage,
};
use std::path::{Path, PathBuf};

mod reflection;
mod wire;
pub(crate) use wire::{decode_metadata, encode_metadata};

/// Evidence for the exact library in a compiled entry. This stays absent for a
/// source-only inspection. Paths, tool binaries and generated MSL stay local.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Build {
    pub namespace: String,
    pub compiler: String,
    pub toolchain: String,
    pub target: MetalTarget,
    pub library_hash: u128,
}

impl Build {
    /// Common part of a linked pair, including the checked deployment in
    /// the SDK identity. The two stage libraries have separate digests.
    pub fn profile_key(&self) -> u128 {
        KeyHasher::new("port-factory/sm13-build/v1")
            .bytes(self.namespace.as_bytes())
            .bytes(self.compiler.as_bytes())
            .bytes(self.toolchain.as_bytes())
            .finish()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StageMetadata {
    pub original_hash: u128,
    pub optimize: bool,
    pub stage_key: u128,
    pub translation: Translation,
    pub build: Option<Build>,
}

impl Translation {
    /// Use the exact arguments supplied to `translate_with_options`.
    pub fn metadata(&self, original_bytes: &[u8], optimize: bool) -> StageMetadata {
        let mut translation = self.clone();
        translation.msl = String::new();
        StageMetadata {
            original_hash: hash128(original_bytes),
            optimize,
            stage_key: self.stage_key(original_bytes),
            translation,
            build: None,
        }
    }
}

impl StageMetadata {
    /// Human-readable inspection data. The player uses the typed fields above.
    pub fn reflection(&self) -> ShaderReflection {
        reflection::reflect(&self.translation, self.stage_key, self.optimize)
    }
}

pub(crate) fn request_key(
    namespace: &str,
    original_hash: u128,
    expected: ShaderStage,
    optimize: bool,
) -> u128 {
    KeyHasher::new("port-factory/sm13-stage/v1")
        .u32(ABI_VERSION)
        .bytes(namespace.as_bytes())
        .u128(original_hash)
        .u32(expected.to_raw())
        .u32(optimize as u32)
        .finish()
}

/// Exact Tier-1 key, shared by standalone CLI export, helper, prewarm and draw.
pub fn artifact_key(namespace: &str, bytes: &[u8], expected: ShaderStage, optimize: bool) -> u128 {
    request_key(namespace, hash128(bytes), expected, optimize)
}

pub(crate) fn artifact_path(namespace: &str, key: u128) -> PathBuf {
    let hex = format!("{key:032x}");
    Path::new(namespace)
        .join(&hex[..2])
        .join(format!("{hex}.aw2s"))
}

/// Check the exact entry in one export directory. This never consults a
/// fallback, process-global cache, compiler, GPU or environment override.
pub fn read_artifact(
    root: &Path,
    namespace: &str,
    bytes: &[u8],
    expected: ShaderStage,
    optimize: bool,
) -> Result<CompiledShader, Error> {
    CompilerPolicy::from_namespace(namespace)
        .ok_or_else(|| Error::InvalidInput("expected native or mixed shader namespace".into()))?;
    let key = artifact_key(namespace, bytes, expected, optimize);
    let path = artifact_path(namespace, key);
    let data = crate::pso_manifest::read_regular_file_nofollow(root, &path)
        .map_err(|e| Error::Io(format!("{}: {e}", root.join(path).display())))?;
    let shader = crate::cache::decode_entry(&data, key)?;
    shader.check_sm13_request(namespace, bytes, expected, optimize, key)?;
    Ok(shader)
}

/// Build a native entry with an explicit SDK. No destination GPU is needed.
pub fn compile_offline(
    bytes: &[u8],
    optimize: bool,
    tools: &MetalToolchain,
) -> Result<CompiledShader, Error> {
    compile_for_namespace(
        bytes,
        None,
        optimize,
        tools,
        &native::native_namespace(tools),
    )
}

pub(crate) fn compile_for_namespace(
    bytes: &[u8],
    expected: Option<ShaderStage>,
    optimize: bool,
    tools: &MetalToolchain,
    namespace: &str,
) -> Result<CompiledShader, Error> {
    if crate::ShaderPipeline::sm13_requires_cache() {
        return Err(Error::Io(
            "SM1–3 compilation disabled in cache-only mode".into(),
        ));
    }
    let target = tools.target().ok_or_else(|| {
        Error::InvalidInput("SM1–3 requires an explicit Metal deployment target".into())
    })?;
    if target.msl.std_version != "metal4.0"
        || target.msl.rtz_fp_conversion
        || target.msl.naga_lang_version != (4, 0)
    {
        return Err(Error::Unsupported(
            "SM1–3 requires the Metal 4.0 safe math profile".into(),
        ));
    }
    let t = translate_with_options(bytes, optimize).map_err(|e| match e.kind {
        ErrorKind::Invalid => Error::InvalidInput(e.to_string()),
        ErrorKind::Unsupported => Error::Unsupported(e.to_string()),
    })?;
    let stage = t.version.stage;
    if let Some(expected) = expected {
        if expected != stage {
            return Err(Error::StageMismatch {
                expected,
                actual: stage,
            });
        }
    }
    let mut meta = t.metadata(bytes, optimize);
    let metallib = tools.compile(&t.msl)?;
    meta.build = Some(Build {
        namespace: namespace.into(),
        compiler: env!("PORT_SHADER_BUILD").into(),
        toolchain: tools.identity().into(),
        target,
        library_hash: hash128(&metallib),
    });
    Ok(CompiledShader {
        producer: ShaderProducer::NativeSm13,
        stage,
        function_name: t.entry_point.into(),
        key: request_key(namespace, meta.original_hash, stage, optimize),
        reflection: meta.reflection(),
        native_bindings: Some(NativeBindings::Sm13(Box::new(meta))),
        metallib,
    })
}

impl CompiledShader {
    pub(crate) fn check_sm13_request(
        &self,
        namespace: &str,
        bytes: &[u8],
        expected: ShaderStage,
        optimize: bool,
        key: u128,
    ) -> Result<(), Error> {
        let meta = self.sm13_metadata()?;
        if self.key != key
            || self.stage != expected
            || meta.original_hash != hash128(bytes)
            || meta.optimize != optimize
            || Some(meta.translation.version) != super::detect(bytes)
            || meta.build.as_ref().is_none_or(|b| b.namespace != namespace)
            || meta
                .translation
                .eliminated
                .last()
                .is_some_and(|&at| at >= bytes.len() / 4)
        {
            return Err(Error::Io(format!(
                "SM1–3 request and artifact {key:032x} disagree"
            )));
        }
        Ok(())
    }

    /// Typed requirements of a loaded SM1–3 library. The wire decoder and
    /// `ShaderPipeline::compile_sm13` validate these against the artifact.
    pub fn sm13_metadata(&self) -> Result<&StageMetadata, Error> {
        match (&self.native_bindings, self.producer) {
            (Some(NativeBindings::Sm13(meta)), ShaderProducer::NativeSm13) => Ok(meta),
            _ => Err(Error::Io(format!(
                "shader {:032x} has no SM1–3 metadata",
                self.key
            ))),
        }
    }

    pub fn sm13(&self) -> Result<&Translation, Error> {
        Ok(&self.sm13_metadata()?.translation)
    }

    pub fn sm13_build(&self) -> Result<&Build, Error> {
        self.sm13_metadata()?.build.as_ref().ok_or_else(|| {
            Error::Io(format!(
                "SM1–3 shader {:032x} has no build evidence",
                self.key
            ))
        })
    }

    /// Check the self-contained record even when opening an individual .aw2s
    /// outside a cache. Installation additionally checks the requested namespace
    /// and the player checks the deployment against its actual OS.
    pub(crate) fn validate_sm13(&self) -> Result<(), Error> {
        let meta = self.sm13_metadata()?;
        let bad = |field| {
            Error::Io(format!(
                "SM1–3 shader {:032x}: inconsistent {field}",
                self.key
            ))
        };
        let build = self.sm13_build()?;
        if !build.target.matches_offline_identity(&build.toolchain) {
            return Err(bad("toolchain deployment"));
        }
        let policy =
            CompilerPolicy::from_namespace(&build.namespace).ok_or_else(|| bad("namespace"))?;
        if policy == CompilerPolicy::Native
            && build.namespace
                != native::recorded_native_namespace(
                    &build.compiler,
                    hash128(build.toolchain.as_bytes()),
                )
        {
            return Err(bad("native compiler fingerprint"));
        }
        if self.key
            != request_key(
                &build.namespace,
                meta.original_hash,
                self.stage,
                meta.optimize,
            )
        {
            return Err(bad("request key"));
        }
        if self.stage != meta.translation.version.stage
            || self.function_name != meta.translation.entry_point
            || self.reflection != meta.reflection()
        {
            return Err(bad("stage, entry or reflection"));
        }
        build.target.check_deployment(&self.metallib)?;
        if hash128(&self.metallib) != build.library_hash {
            return Err(bad("library digest"));
        }
        Ok(())
    }
}
