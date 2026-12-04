//! SM1–3 never passes through a DXBC/MSC request or its fallback aliases.
use super::{
    decode_entry, run_cache_only, Backend, BackendKind, CacheConfig, ShaderCache, ShaderPipeline,
    GLOBAL_PIPELINE,
};
use crate::{
    hash::hash128, native_sm13 as sm, precompiled, pso_manifest::read_regular_file_nofollow,
    CompiledShader, CompilerPolicy, Error, ShaderStage,
};
use std::{
    io::ErrorKind,
    path::Path,
    sync::{atomic::Ordering::Relaxed, Arc},
};

impl ShaderPipeline {
    /// Query without initializing the global compiler, even inside a scoped
    /// verification on a development host.
    pub fn sm13_requires_cache() -> bool {
        Self::requires_precompiled()
    }

    /// Only resolve prebuilt stages. A scoped check before the global pipeline
    /// opens must neither discover a helper nor pin the process to cache-only.
    pub fn load_sm13(
        bytes: &[u8],
        expected: ShaderStage,
        optimize: bool,
    ) -> Result<Arc<CompiledShader>, Error> {
        run_cache_only(|| {
            if let Some(Ok(p)) = GLOBAL_PIPELINE.get() {
                return p.compile_sm13(bytes, expected, optimize);
            }
            if BackendKind::from_env() == Some(BackendKind::CacheOnly) {
                return Self::global()?.compile_sm13(bytes, expected, optimize);
            }
            Self::with_backend(CacheConfig::from_env(), BackendKind::CacheOnly)?
                .compile_sm13(bytes, expected, optimize)
        })
    }

    /// Build or load one exact native token stream. Both stages are standalone
    /// because D3D8/9 creates them before it supplies the vertex declaration.
    pub fn compile_sm13(
        &self,
        bytes: &[u8],
        expected: ShaderStage,
        optimize: bool,
    ) -> Result<Arc<CompiledShader>, Error> {
        let ns = self.converter_fingerprint();
        if CompilerPolicy::from_namespace(ns) != Some(self.policy()) {
            return Err(Error::Unsupported(format!(
                "SM1–3 needs an exact native or mixed namespace, got {ns:?}. Set PORT_SHADER_COMPILER=native or supply the precompiled fingerprint"
            )));
        }
        let original = hash128(bytes);
        let key = sm::request_key(ns, original, expected, optimize);
        let read_only = Self::requires_precompiled() || self.backend() == BackendKind::CacheOnly;
        let shader = if read_only {
            self.cache.lookup_exact(key, self.backend() == BackendKind::CacheOnly).map_err(|e| Error::Io(format!(
                "SM1–3 cache-only {expected:?} {original:032x}, optimize={optimize}, key {key:032x} in {ns}: {e}. Record this stage and rebuild the shader bundle"
            )))?
        } else {
            self.cache.get_or_compile(key, || match &self.backend {
                Backend::InProcess(c) => sm::compile_for_namespace(
                    bytes,
                    Some(expected),
                    optimize,
                    c.native_tools()?,
                    ns,
                ),
                Backend::Helper(c) => c.compile_sm13(bytes, expected, optimize, key),
                Backend::CacheOnly => unreachable!(),
            })?
        };
        shader.check_sm13_request(ns, bytes, expected, optimize, key)?;
        if read_only && std::env::var_os("PORT_SHADER_TARGET").is_some() {
            let requested = crate::native::native_target()?;
            let target = shader.sm13_build()?.target;
            if target != requested {
                return Err(Error::Io(format!(
                    "SM1–3 deployment {target:?} differs from requested {requested:?}"
                )));
            }
        }
        if !read_only {
            if let Some(writer) = self.manifest() {
                if let Err(e) = writer.record_sm13(bytes, expected, optimize) {
                    log::warn!(target: "shaders", "SM1–3 shader manifest: {e}");
                }
            }
        }
        Ok(shader)
    }
}

impl ShaderCache {
    /// A strict read must never delete a corrupt file, repair it from another
    /// directory or let a writable cache override an activated package.
    pub(super) fn lookup_exact(&self, key: u128, player: bool) -> Result<Arc<CompiledShader>, Error> {
        let ns = self.namespace();
        let active = precompiled::active();
        if active.is_some_and(|b| b.namespace != ns) {
            return Err(Error::Io("active shader namespace mismatch".into()));
        }
        // A scoped verifier on a build host must prove the entry was persisted,
        // even if live compilation already populated the memory cache.
        let allow_memory = player && active.is_none();
        if allow_memory {
            if let Some(hit) = self.memory.read().unwrap().get(&key) {
                self.counters.memory_hits.fetch_add(1, Relaxed);
                return Ok(hit.clone());
            }
        }
        let rel = sm::artifact_path(ns, key);
        let roots = if let Some(b) = active {
            [Some(b.root.as_path()), None]
        } else {
            [
                self.config.disk_dir.as_deref(),
                self.fallback_dir().and_then(Path::parent),
            ]
        };
        for root in roots.into_iter().flatten() {
            let bytes = match read_regular_file_nofollow(root, &rel) {
                Ok(bytes) => bytes,
                Err(e) if e.kind() == ErrorKind::NotFound => continue,
                Err(e) => {
                    self.counters.disk_errors.fetch_add(1, Relaxed);
                    return Err(Error::Io(format!("{}: {e}", root.join(&rel).display())));
                }
            };
            let shader = Arc::new(decode_entry(&bytes, key).inspect_err(|_| {
                self.counters.disk_errors.fetch_add(1, Relaxed);
            })?);
            self.counters
                .disk_bytes_read
                .fetch_add(bytes.len() as u64, Relaxed);
            self.counters.disk_hits.fetch_add(1, Relaxed);
            if allow_memory {
                self.insert_memory(key, &shader);
            }
            return Ok(shader);
        }
        Err(Error::Io("missing precompiled library".into()))
    }
}
