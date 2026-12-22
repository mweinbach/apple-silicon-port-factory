//! Process-wide Metal 4 `PipelineCache` (`MTL4Compiler` + `MTL4Archive`) and
//! `MTLLibrary` / function-descriptor helpers shared across all graphics backends.

use dxil_metal::pso_cache::{self, Library, PipelineCache, PipelineCacheStats};
use dxil_metal::CompiledShader;
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_foundation::NSString;
use objc2_metal::*;
use std::collections::HashMap;
use std::ops::Deref;
use std::sync::{Mutex, OnceLock};

pub type MtlLibrary = ProtocolObject<dyn MTLLibrary>;
pub type MtlComputePipeline = ProtocolObject<dyn MTLComputePipelineState>;
pub type MtlRenderPipeline = ProtocolObject<dyn MTLRenderPipelineState>;

struct Cache(PipelineCache);
unsafe impl Send for Cache {}
unsafe impl Sync for Cache {}

static PSO_CACHE: OnceLock<Result<Cache, String>> = OnceLock::new();
static IOS_POST_BATCH_HOOK: OnceLock<fn()> = OnceLock::new();

/// Register an optional backend hook invoked on iOS after each mid-frame PSO
/// batch flush + `MTL4Compiler` reset (e.g. `d3d12-metal` evicting its library
/// map and logging a memory snapshot).
pub fn register_ios_post_batch_hook(hook: fn()) {
    let _ = IOS_POST_BATCH_HOOK.set(hook);
}

struct ExactLibs(Mutex<HashMap<(u128, u128, u64), Library>>);
unsafe impl Send for ExactLibs {}
unsafe impl Sync for ExactLibs {}

static EXACT_LIBS: OnceLock<ExactLibs> = OnceLock::new();

/// Evict all cached content-addressed `MTLLibrary` handles shared across backends.
pub fn trim_library_cache() -> usize {
    EXACT_LIBS
        .get()
        .map(|m| {
            let mut g = m.0.lock().unwrap();
            let n = g.len();
            g.clear();
            n
        })
        .unwrap_or(0)
}

fn on_ios_pso_batch() {
    if let Some(hook) = IOS_POST_BATCH_HOOK.get() {
        hook();
    }
    let dropped_exact_libs = trim_library_cache();
    if let Some(d) = crate::device::device() {
        let _ = crate::upload::trim_pool(d);
    }
    let dropped_shader_bytes = dxil_metal::ShaderPipeline::trim_memory_if_initialized();
    crate::device::release_malloc_pressure();
    log::info!(
        target: "metal",
        "pipeline::pso_batch: reset MTL4Compiler, evicted {dropped_exact_libs} shared libraries and {:.1} MiB of cached metallibs",
        dropped_shader_bytes as f64 / (1024.0 * 1024.0)
    );
}

/// The process-wide PSO cache (`PORT_PSO_CACHE` / `AW2_PSO_CACHE`, archives per GPU/OS).
pub fn pso_cache() -> Result<&'static PipelineCache, String> {
    PSO_CACHE
        .get_or_init(|| {
            let d = crate::device::device().ok_or("no device")?;
            PipelineCache::from_env(&d.dev)
                .map(|c| {
                    if cfg!(target_os = "ios") {
                        c.set_post_batch_hook(on_ios_pso_batch);
                    }
                    Cache(c)
                })
                .map_err(|e| format!("PSO cache: {e}"))
        })
        .as_ref()
        .map(|c| &c.0)
        .map_err(Clone::clone)
}

/// Returns the already-initialized process-wide PSO cache without lazily creating it.
#[inline]
pub fn pso_cache_if_initialized() -> Option<&'static PipelineCache> {
    PSO_CACHE.get().and_then(|r| r.as_ref().ok()).map(|c| &c.0)
}

/// Flush newly compiled pipelines mid-session to an incremental on-disk archive.
pub fn flush_pso_cache() {
    if let Ok(c) = pso_cache() {
        match c.flush_incremental() {
            Ok(Some(p)) => log::info!(target: "metal", "PSO cache: wrote {}", p.display()),
            Ok(None) => {}
            Err(e) => log::warn!(target: "metal", "PSO cache flush: {e}"),
        }
    }
}

/// Flush newly compiled pipelines only if at least `min_compiles` cold compilations
/// have accumulated since the last flush.
pub fn flush_pso_cache_if_burst(min_compiles: u64) {
    if let Some(c) = pso_cache_if_initialized() {
        match c.flush_if_dirty_compiles(min_compiles) {
            Ok(Some(p)) => log::info!(target: "metal", "PSO cache (burst): wrote {}", p.display()),
            Ok(None) => {}
            Err(e) => log::warn!(target: "metal", "PSO cache burst flush: {e}"),
        }
    }
}

/// Final flush at process exit: writes newly compiled pipelines, completes
/// compaction if active, and advances `prewarmed_manifests.txt` when safe.
/// Safe to invoke from exit hooks without lazily initializing Metal.
pub fn flush_pso_cache_if_initialized() {
    if let Some(c) = pso_cache_if_initialized() {
        match c.flush() {
            Ok(Some(p)) => {
                log::info!(target: "metal", "PSO cache (exit): wrote {}", p.display());
                crate::recipes::note_session_flushed(c);
            }
            Ok(None) => {
                crate::recipes::note_session_flushed(c);
            }
            Err(e) => log::warn!(target: "metal", "PSO cache flush (exit): {e}"),
        }
    }
}

/// Plain snapshot of Tier-1 shader converter and Tier-2 Metal 4 PSO cache counters
/// for boot reports. Never lazily initializes Metal or `dxil-metald`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ShaderReportStats {
    pub tier1_initialized: bool,
    pub tier1_memory_hits: u64,
    pub tier1_disk_hits: u64,
    pub tier1_compiles: u64,
    pub tier1_failures: u64,
    pub tier1_compile_ms: u64,
    pub pso_initialized: bool,
    pub pso_memory_hits: u64,
    pub pso_archive_hits: u64,
    pub pso_compiles: u64,
    pub pso_failures: u64,
    pub pso_compile_ms: u64,
}

/// Snapshot Tier-2 Metal 4 PSO cache stats if initialized.
pub fn pso_cache_stats_if_initialized() -> Option<PipelineCacheStats> {
    pso_cache_if_initialized().map(PipelineCache::stats)
}

/// Combined Tier-1 + Tier-2 shader stats snapshot without lazily initializing either subsystem.
pub fn shader_report_stats_if_initialized() -> ShaderReportStats {
    let mut s = ShaderReportStats::default();
    if let Some(t1) = dxil_metal::ShaderPipeline::stats_if_initialized() {
        s.tier1_initialized = true;
        s.tier1_memory_hits = t1.memory_hits;
        s.tier1_disk_hits = t1.disk_hits;
        s.tier1_compiles = t1.compiles;
        s.tier1_failures = t1.compile_failures;
        s.tier1_compile_ms = t1.compile_nanos / 1_000_000;
    }
    if let Some(t2) = pso_cache_stats_if_initialized() {
        s.pso_initialized = true;
        s.pso_memory_hits = t2.memory_hits;
        s.pso_archive_hits = t2.archive_hits;
        s.pso_compiles = t2.compiles;
        s.pso_failures = t2.failures;
        s.pso_compile_ms = t2.compile_nanos / 1_000_000;
    }
    s
}

/// Build an `MTL4LibraryFunctionDescriptor` referencing `name` inside `lib`.
pub fn function_descriptor(
    lib: &MtlLibrary,
    name: &str,
) -> Retained<MTL4LibraryFunctionDescriptor> {
    let f = MTL4LibraryFunctionDescriptor::new();
    f.setName(Some(&NSString::from_str(name)));
    f.setLibrary(Some(lib));
    f
}

/// Load a `MTLLibrary` directly from `shader`'s exact metallib bytes (preserving
/// descriptor-export routing when enabled). Results are cached by
/// `(shader.key, hash128(&shader.metallib), dev.registryID())` so replaced or
/// malformed bytes can never alias a prior library, while repeated PSO links
/// sharing a shader reuse the compiled `MTLLibrary`.
pub fn exact_library_on(
    dev: &crate::device::MtlDevice,
    shader: &CompiledShader,
    label: &str,
) -> Result<Library, String> {
    objc2::rc::autoreleasepool(|_| {
        if let Some(lib) = pso_cache::export_library(dev, shader).map_err(|e| e.to_string())? {
            return Ok(lib);
        }
        let cache_key = (
            shader.key,
            dxil_metal::hash::hash128(&shader.metallib),
            dev.registryID(),
        );
        let libs = EXACT_LIBS.get_or_init(|| ExactLibs(Mutex::new(HashMap::new())));
        if let Some(lib) = libs.0.lock().unwrap().get(&cache_key) {
            return Ok(lib.clone());
        }
        let data = dispatch2::DispatchData::from_bytes(&shader.metallib);
        let lib = dev
            .newLibraryWithData_error(&data)
            .map_err(|e| format!("{label} library {:032x}: {e}", shader.key))?;
        let mut g = libs.0.lock().unwrap();
        if cfg!(target_os = "ios") && g.len() >= 128 {
            g.clear();
        }
        Ok(g.entry(cache_key).or_insert(lib).clone())
    })
}

/// Convenience wrapper around [`exact_library_on`] using the shared Metal 4 device.
pub fn exact_library(shader: &CompiledShader, label: &str) -> Result<Library, String> {
    let d = crate::device::device().ok_or_else(|| format!("{label} requires a Metal 4 device"))?;
    exact_library_on(&d.dev, shader, label)
}

/// Compile an MSL source string into a `MTLLibrary` using the process-wide `MTL4Compiler`.
pub fn library_from_source_with_opts(
    name: &str,
    source: &str,
    fast_math: bool,
) -> Result<Retained<MtlLibrary>, String> {
    pso_cache()?
        .library_from_source_with_opts(name, source, fast_math)
        .map_err(|e| format!("{e}"))
}

/// Apply standard immutable-pipeline compile options (respecting active shader validation).
pub fn apply_immutable_pipeline_options(desc: &MTL4PipelineDescriptor) {
    let opts = MTL4PipelineOptions::new();
    opts.setShaderValidation(if crate::device::shader_validation_enabled() {
        MTLShaderValidation::Enabled
    } else {
        MTLShaderValidation::Disabled
    });
    opts.setShaderReflection(MTL4ShaderReflection::None);
    desc.setOptions(Some(&opts));
}

/// Zero-overhead pipeline state reference: borrows `&self.pso` on the common path
/// and holds a cloned `Retained<T>` only after lazy re-specialization.
pub enum PsoRef<'a, T: ?Sized + objc2::Message> {
    Borrowed(&'a T),
    Owned(Retained<T>),
}

impl<T: ?Sized + objc2::Message> Deref for PsoRef<'_, T> {
    type Target = T;
    #[inline(always)]
    fn deref(&self) -> &T {
        match self {
            Self::Borrowed(r) => r,
            Self::Owned(r) => r,
        }
    }
}
