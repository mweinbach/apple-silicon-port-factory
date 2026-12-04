//! SM1–3 never passes through a DXBC/MSC request or its fallback aliases.
use super::{
    build_disabled, decode_entry, run_cache_only, Backend, BackendKind, CacheConfig, ShaderCache,
    ShaderPipeline, GLOBAL_PIPELINE,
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

fn read_only() -> bool {
    #[cfg(feature = "metal")]
    if crate::pso_cache::is_archive_only_mode() {
        return true;
    }
    build_disabled()
}

impl ShaderPipeline {
    /// Query without initializing the global compiler, even inside a scoped
    /// verification on a development host.
    pub fn sm13_requires_cache() -> bool {
        read_only() || Self::backend_if_initialized() == Some(BackendKind::CacheOnly)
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
            if BackendKind::from_env() == Some(BackendKind::CacheOnly)
                || cfg!(target_os = "ios")
                || precompiled::active().is_some()
            {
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
        let shader = if Self::sm13_requires_cache() || self.backend() == BackendKind::CacheOnly {
            self.cache.lookup_exact(key).map_err(|e| Error::Io(format!(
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
        let meta = shader.sm13_metadata()?;
        if shader.key != key
            || shader.stage != expected
            || meta.original_hash != original
            || meta.optimize != optimize
            || Some(meta.translation.version) != sm::detect(bytes)
            || meta.build.as_ref().is_none_or(|b| b.namespace != ns)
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
        if !Self::sm13_requires_cache() && self.backend() != BackendKind::CacheOnly {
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
    fn lookup_exact(&self, key: u128) -> Result<Arc<CompiledShader>, Error> {
        let ns = self.namespace();
        let active = precompiled::active();
        if active.is_some_and(|b| b.namespace != ns) {
            return Err(Error::Io("active shader namespace mismatch".into()));
        }
        if active.is_none() {
            if let Some(hit) = self.memory.read().unwrap().get(&key) {
                self.counters.memory_hits.fetch_add(1, Relaxed);
                return Ok(hit.clone());
            }
        }
        let hex = format!("{key:032x}");
        let rel = Path::new(ns).join(&hex[..2]).join(format!("{hex}.aw2s"));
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
            if active.is_none() {
                self.insert_memory(key, &shader);
            }
            return Ok(shader);
        }
        Err(Error::Io("missing precompiled library".into()))
    }
}
