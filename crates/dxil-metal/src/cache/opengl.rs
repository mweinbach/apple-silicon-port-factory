//! The GL lookup path hashes guest bytes before any source or tool inspection.
use super::*;
use crate::spirv_metal::opengl as gl;

impl ShaderPipeline {
    /// Standalone native stages can infer a sole matching cache when no exact
    /// profile was supplied. A sealed or explicit namespace can also name a
    /// mixed build. In that case let the normal reader check its policy.
    pub(crate) fn native_stage_reader(
        config: CacheConfig,
        policy: CompilerPolicy,
    ) -> Result<Self, Error> {
        if crate::precompiled::active().is_some()
            || ["PORT_SHADER_FINGERPRINT", "AW2_SHADER_FINGERPRINT"]
                .iter()
                .any(|k| std::env::var(k).is_ok_and(|v| !v.trim().is_empty()))
        {
            Self::with_backend(config, BackendKind::CacheOnly)
        } else {
            Self::with_policy(config, BackendKind::CacheOnly, policy)
        }
    }

    /// GL always needs a native producer. Keep the default Direct3D policy and
    /// its converter discovery independent of opening a WGL context. Use a
    /// separate reader if a scoped replay starts after a compiler has warmed.
    pub fn opengl_global() -> Result<&'static Self, Error> {
        static COMPILER: OnceLock<Result<ShaderPipeline, Error>> = OnceLock::new();
        static READER: OnceLock<Result<ShaderPipeline, Error>> = OnceLock::new();
        let sealed = source_compilation_disabled();
        // Share memory, capture deduplication and accounting with an explicitly
        // native or mixed process. A scoped verification may only reuse an
        // already opened pipeline, since global() can otherwise discover tools.
        if let Some(Ok(p)) = GLOBAL_PIPELINE.get() {
            if p.policy() != CompilerPolicy::Msc {
                return Ok(p);
            }
        }
        let policy = CompilerPolicy::from_env()?;
        if !sealed && policy != CompilerPolicy::Msc {
            return Self::global();
        }
        let slot = if sealed { &READER } else { &COMPILER };
        slot.get_or_init(|| {
            let config = CacheConfig::from_env();
            let pipeline = if sealed {
                Self::native_stage_reader(config, gl_policy(policy))?
            } else {
                let backend = BackendKind::from_env().unwrap_or(BackendKind::InProcess);
                let p = Self::with_policy(config, backend, gl_policy(policy))?;
                // Direct3D and OpenGL can append to the same standalone log
                // in one process even when their compiler policies differ.
                p.set_manifest(crate::manifest::ManifestWriter::global());
                p
            };
            Ok(pipeline)
        })
        .as_ref()
        .map_err(Clone::clone)
    }

    pub fn compile_opengl(
        &self,
        source: &str,
        stage: ShaderStage,
        optimize: bool,
    ) -> Result<Arc<CompiledShader>, Error> {
        let ns = self.converter_fingerprint();
        let key = gl::stage_key(ns, source, stage, optimize);
        let read_only = source_compilation_disabled() || self.backend() == BackendKind::CacheOnly;
        let shader = if read_only {
            self.cache.lookup_exact(key, self.backend() == BackendKind::CacheOnly).map_err(|e| Error::Io(format!(
                "OpenGL {stage:?} cache-only lookup {key:032x} in {ns} failed. Recapture the original stage and rebuild the cache. {e}"
            )))?
        } else {
            if self.policy() == CompilerPolicy::Msc {
                return Err(Error::Unsupported(
                    "OpenGL prewarming requires PORT_SHADER_COMPILER=native or prefer-native"
                        .into(),
                ));
            }
            self.cache.get_or_compile(key, || match &self.backend {
                Backend::InProcess(c) => {
                    gl::compile_in_namespace(ns, source, stage, optimize, c.native_tools()?)
                }
                Backend::Helper(c) => c.compile_opengl(source, stage, optimize, key),
                Backend::CacheOnly => unreachable!(),
            })?
        };
        let m = gl::validate_artifact(&shader)?;
        if shader.stage != stage
            || shader.key != key
            || m.original_hash != hash128(source.as_bytes())
            || m.optimize != optimize
        {
            return Err(Error::Io(format!(
                "incompatible OpenGL stage for {key:032x}"
            )));
        }
        // A loose player can infer a single matching compiler namespace
        // without SDK discovery. It must still honor an explicit deployment.
        if read_only && std::env::var_os("PORT_SHADER_TARGET").is_some() {
            let requested = crate::native::native_target()?;
            let build = m
                .build
                .as_ref()
                .expect("validate_artifact checked the build");
            let recorded = crate::native::parse_target(&build.target)?;
            if recorded != requested {
                return Err(Error::Io(format!(
                    "OpenGL deployment {recorded:?} differs from requested {requested:?}"
                )));
            }
        }
        if !read_only {
            if let Some(writer) = self.manifest() {
                if let Err(e) = writer.record_opengl(source, stage, optimize) {
                    log::warn!(target: "shaders", "OpenGL shader manifest: {e}");
                }
            }
        }
        Ok(shader)
    }
}

fn gl_policy(requested: CompilerPolicy) -> CompilerPolicy {
    match requested {
        CompilerPolicy::Msc => CompilerPolicy::Native,
        other => other,
    }
}
