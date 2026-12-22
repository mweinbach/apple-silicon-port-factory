//! Thread-safe two-level (memory + disk) cache of converted shaders with concurrent-compile
//! de-duplication, and the [`ShaderPipeline`] front end the D3D12 layer uses.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::Instant;

use crate::compiler::{stage_in_shader, CompileOptions, CompileRequest, CompiledShader, InputElement};
use crate::native::DirectCompiler;
use crate::selection::Route;
use crate::CompilerPolicy;
use crate::hash::{hash128, KeyHasher};
use crate::reflection::ShaderStage;
use crate::root_signature::RootSignature;
use crate::wire::{self, Reader, Writer};
use crate::Error;

mod groups;
mod sm13;
mod opengl;
mod vulkan;
pub(crate) mod provenance;
mod reuse;
pub(crate) use reuse::MslReuse;
pub use reuse::{MslReuseStats, StandaloneReuseStats};
pub use groups::{ray_dispatch_key, graphics_group_key, group_stage_key, mesh_group_key, LinkedStages, MeshStages, StageVariants};

static GLOBAL_PIPELINE: OnceLock<Result<ShaderPipeline, Error>> = OnceLock::new();

pub(crate) const LEGACY_MAGIC: &[u8; 8] = b"AW2SHC02";
pub(crate) const FILE_MAGIC: &[u8; 8] = b"AW2SHC03";
pub(crate) const BINDINGS_MAGIC: &[u8; 8] = b"AW2SHC04";

pub(crate) fn entry_version(bytes: &[u8]) -> Option<u8> {
    match bytes.get(..8)? {
        b"AW2SHC02" => Some(2),
        b"AW2SHC03" => Some(3),
        b"AW2SHC04" => Some(4),
        _ => None,
    }
}

/// Cache configuration.
#[derive(Debug, Clone)]
pub struct CacheConfig {
    /// Disk cache root (`None` = memory only).
    pub disk_dir: Option<PathBuf>,
    /// Upper bound on metallib bytes kept in memory (entries beyond it are served from disk).
    pub memory_limit_bytes: u64,
}

impl CacheConfig {
    /// `PORT_SHADER_CACHE` / `AW2_SHADER_CACHE` = directory, or `off`/`0`/empty to disable the disk cache.
    /// Default: `~/Translator/ShaderCache` on macOS, `~/Library/Caches/port-factory/ShaderCache` on iOS
    /// (where `$HOME` itself is read-only), or `$TRANSLATOR_HOME/ShaderCache`.
    pub fn from_env() -> Self {
        let disk_dir = match std::env::var_os("PORT_SHADER_CACHE")
            .or_else(|| std::env::var_os("AW2_SHADER_CACHE"))
        {
            Some(v) if v.is_empty() || v == "0" || v == "off" => None,
            Some(v) => Some(PathBuf::from(v)),
            None => std::env::var_os("TRANSLATOR_HOME")
                .or_else(|| std::env::var_os("AW2_DRIVE_C"))
                .map(|p| Path::new(&p).join("ShaderCache"))
                .or_else(|| {
                    std::env::var_os("HOME").map(|h| {
                        if cfg!(target_os = "ios") {
                            Path::new(&h).join("Library/Caches/port-factory/ShaderCache")
                        } else {
                            Path::new(&h).join("Translator/ShaderCache")
                        }
                    })
                }),
        };
        let default_mem_mb: u64 = if cfg!(target_os = "ios") { 32 } else { 512 };
        let mem_mb = std::env::var("PORT_SHADER_CACHE_MEM_MB")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .unwrap_or(default_mem_mb);
        Self { disk_dir, memory_limit_bytes: mem_mb << 20 }
    }
    pub fn memory_only() -> Self {
        Self { disk_dir: None, memory_limit_bytes: 512 << 20 }
    }
}

/// Snapshot of cache counters.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CacheStats {
    pub memory_hits: u64,
    pub disk_hits: u64,
    /// Backend build attempts, excluding route checks and materializing a reused stage.
    pub compiles: u64,
    pub compile_failures: u64,
    /// New exact artifacts made from another build of the same stage in this pipeline.
    pub stage_reuses: u64,
    /// Host translations for mixed linked-stage checks (including declines).
    pub native_probes: u64,
    /// Mixed checks served from a previous or concurrent host translation.
    pub native_probe_hits: u64,
    /// Requests served from the negative (known-failing) cache.
    pub negative_hits: u64,
    /// Requests that waited on another thread's in-flight compile of the same key.
    pub dedup_waits: u64,
    pub disk_bytes_read: u64,
    pub disk_bytes_written: u64,
    pub disk_errors: u64,
    pub compile_nanos: u64,
}

#[derive(Default)]
struct Counters {
    memory_hits: AtomicU64,
    disk_hits: AtomicU64,
    compiles: AtomicU64,
    compile_failures: AtomicU64,
    stage_reuses: AtomicU64,
    native_probes: AtomicU64,
    native_probe_hits: AtomicU64,
    negative_hits: AtomicU64,
    dedup_waits: AtomicU64,
    disk_bytes_read: AtomicU64,
    disk_bytes_written: AtomicU64,
    disk_errors: AtomicU64,
    compile_nanos: AtomicU64,
}

type Cell = Arc<OnceLock<Result<Arc<CompiledShader>, Error>>>;

std::thread_local! {
    static SHADER_CACHE_ONLY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Executes `f` in strict cache-only mode on the current thread: Tier-1 shader lookups succeed
/// only from memory, primary disk cache, or bundled fallback cache and return `Err(Error::Load)`
/// on miss without invoking Metal Shader Converter / `dxil-metald` or poisoning negative caches.
pub fn run_cache_only<R>(f: impl FnOnce() -> R) -> R {
    struct Guard(bool);
    impl Drop for Guard {
        fn drop(&mut self) {
            SHADER_CACHE_ONLY.with(|c| c.set(self.0));
        }
    }
    let prev = SHADER_CACHE_ONLY.with(|c| c.replace(true));
    let _g = Guard(prev);
    f()
}

/// Returns `true` while executing inside [`run_cache_only`] on the current thread.
pub fn is_cache_only_mode() -> bool {
    SHADER_CACHE_ONLY.with(|c| c.get())
}

/// Applies even to direct converter calls and helper startup outside a
/// ShaderPipeline. A sealed player must never discover a build tool.
pub(crate) fn build_disabled() -> bool {
    cfg!(target_os = "ios")
        || is_cache_only_mode()
        || BackendKind::from_env() == Some(BackendKind::CacheOnly)
        || crate::precompiled::sealed()
}

/// Check policy before discovering tools or compiling auxiliary Metal source.
/// Observing a resolved cache-only backend must not initialize a converter.
pub fn source_compilation_disabled() -> bool {
    #[cfg(feature = "metal")]
    if crate::pso_cache::is_archive_only_mode() {
        return true;
    }
    build_disabled() || ShaderPipeline::backend_if_initialized() == Some(BackendKind::CacheOnly)
}

/// Memory + disk cache keyed by a 128-bit content key.
pub struct ShaderCache {
    config: CacheConfig,
    /// Subdirectory for the loaded converter build (old builds' entries are simply ignored).
    namespace: String,
    /// Optional read-only fallback directory (e.g. bundled `Contents/Resources/ShaderCache/<ns>`).
    fallback_dir: Option<PathBuf>,
    /// Converter namespace of `fallback_dir` when present (may differ from `namespace` when a
    /// bundled `irX.Y.Z-uuid-*` cache seeds a host `irX.Y.Z-<size>-<mtime>` cache or vice versa).
    fallback_namespace: Option<String>,
    /// Maps a primary-namespace shader key to its corresponding fallback-namespace key when the
    /// primary and fallback caches use different converter namespaces (needed so synthesized
    /// `stage_in` entries can resolve and re-key from the fallback cache alongside their VS).
    fallback_keys: RwLock<HashMap<u128, u128>>,
    memory: RwLock<HashMap<u128, Arc<CompiledShader>>>,
    memory_bytes: AtomicU64,
    inflight: Mutex<HashMap<u128, Cell>>,
    failed: Mutex<HashMap<u128, Error>>,
    /// Transient failures seen per key (see [`Self::get_or_compile`]).
    transient: Mutex<HashMap<u128, u32>>,
    // Created only on a mixed build miss. Never consulted by exact lookups.
    reuse: OnceLock<reuse::Reuse>,
    // Strict host-only build accelerator. Never consulted by exact lookups.
    msl_reuse: OnceLock<MslReuse>,
    counters: Counters,
}

fn resolve_namespace_dir(root: &Path, namespace: &str) -> Option<PathBuf> {
    let exact = root.join(namespace);
    if exact.is_dir() {
        return Some(exact);
    }
    // A Port Factory digest includes the producer set, ABI and toolchain.
    // A name that shares its prefix can contain different code for the same request.
    if namespace.starts_with("pf2-") {
        return None;
    }
    let mut prefixes = Vec::new();
    if let Some((prefix, _suffix)) = namespace.rsplit_once('-') {
        prefixes.push(format!("{prefix}-"));
    }
    // Match any converter cache built by the same Metal Shader Converter version (`irX.Y.Z-*`)
    // symmetrically across UUID-keyed (`ir4.0.1-uuid-<hex>`) and legacy mtime-keyed
    // (`ir4.0.1-<size>-<mtime>`) directories.
    if namespace.starts_with("ir") {
        if let Some((ver_prefix, _rest)) = namespace.split_once('-') {
            let ver_dash = format!("{ver_prefix}-");
            if !prefixes.contains(&ver_dash) {
                prefixes.push(ver_dash);
            }
        }
    }
    for prefix_dash in prefixes {
        if let Ok(entries) = std::fs::read_dir(root) {
            let mut matches: Vec<PathBuf> = entries
                .flatten()
                .filter_map(|entry| {
                    let name = entry.file_name();
                    let name = name.to_str()?;
                    (name.starts_with(&prefix_dash) && entry.path().is_dir()).then(|| entry.path())
                })
                .collect();
            matches.sort();
            if let Some(first) = matches.into_iter().next() {
                return Some(first);
            }
        }
    }
    None
}

fn is_fallback_disabled(v: &std::ffi::OsStr) -> bool {
    v.to_str().is_some_and(|s| {
        let t = s.trim();
        t == "0" || t.eq_ignore_ascii_case("off") || t.eq_ignore_ascii_case("none")
    })
}

fn fallback_cache_roots() -> Vec<PathBuf> {
    if let Some(bundle) = crate::precompiled::active() {
        return vec![bundle.root.clone()];
    }
    let mut roots = Vec::new();
    if let Some(v) = std::env::var_os("PORT_SHADER_CACHE_FALLBACK").filter(|v| !v.is_empty()) {
        if is_fallback_disabled(&v) {
            return roots;
        }
        roots.push(PathBuf::from(v));
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            // Flat iOS `.app` bundle layout (`<App>.app/ShaderCache`).
            roots.push(parent.join("ShaderCache"));
            // macOS `.app` bundle layout (`<App>.app/Contents/Resources/ShaderCache`).
            roots.push(parent.join("../Resources/ShaderCache"));
        }
    }
    if let Some(home) = std::env::var_os("HOME") {
        roots.push(Path::new(&home).join("Library/Caches/port-factory/shaders"));
    }
    roots
}

/// Scans a cache root for a precompiled converter namespace subdirectory (`ir*`).
fn find_precompiled_namespace_in(root: &Path) -> Option<String> {
    let entries = std::fs::read_dir(root).ok()?;
    let mut ir_dirs: Vec<String> = Vec::new();
    for entry in entries.flatten() {
        if !entry.path().is_dir() {
            continue;
        }
        let name = entry.file_name();
        let Some(s) = name.to_str() else {
            continue;
        };
        if s.starts_with("ir") {
            ir_dirs.push(s.to_string());
        }
    }
    ir_dirs.sort();
    ir_dirs.pop()
}

/// Discovers the best precompiled namespace for [`BackendKind::CacheOnly`]:
/// 1. Explicit `PORT_SHADER_FINGERPRINT` / `AW2_SHADER_FINGERPRINT`
/// 2. Any `ir*` converter directory in `config.disk_dir`
/// 3. Any `ir*` converter directory in [`fallback_cache_roots`]
fn discover_precompiled_namespace(config: &CacheConfig) -> Option<String> {
    if let Some(bundle) = crate::precompiled::active() {
        return Some(bundle.namespace.clone());
    }
    if let Some(fp) = std::env::var("PORT_SHADER_FINGERPRINT")
        .or_else(|_| std::env::var("AW2_SHADER_FINGERPRINT"))
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
    {
        return Some(fp);
    }
    if let Some(dir) = config.disk_dir.as_deref() {
        if let Some(ns) = find_precompiled_namespace_in(dir) {
            return Some(ns);
        }
    }
    for root in fallback_cache_roots() {
        if let Some(ns) = find_precompiled_namespace_in(&root) {
            return Some(ns);
        }
    }
    None
}

/// Select an exact prebuilt compiler profile without executing tools. A sealed
/// profile (or an explicit fingerprint) can supply the policy on a player.
fn precompiled_profile(
    config: &CacheConfig,
    requested: Option<CompilerPolicy>,
) -> Result<(CompilerPolicy, String), Error> {
    let explicit = crate::precompiled::active().is_some()
        || ["PORT_SHADER_FINGERPRINT", "AW2_SHADER_FINGERPRINT"].iter()
            .any(|k| std::env::var(k).is_ok_and(|s| !s.trim().is_empty()));
    let policy = requested.unwrap_or_default();
    let ns = if explicit || policy == CompilerPolicy::Msc {
        discover_precompiled_namespace(config).unwrap_or_else(|| "cache-only".into())
    } else {
        let mut names = std::collections::BTreeSet::new();
        for root in config.disk_dir.iter().cloned().chain(fallback_cache_roots()) {
            let Ok(dirs) = std::fs::read_dir(root) else { continue };
            for dir in dirs.flatten() {
                let name = dir.file_name().to_string_lossy().into_owned();
                if CompilerPolicy::from_namespace(&name) == Some(policy) && dir.path().is_dir() {
                    names.insert(name);
                }
            }
        }
        if names.len() != 1 {
            return Err(Error::Load(format!(
                "found {} matching shader namespaces. Set PORT_SHADER_FINGERPRINT to the exact precompiled build", names.len()
            )));
        }
        names.pop_first().unwrap()
    };
    let parsed = CompilerPolicy::from_namespace(&ns);
    let policy = parsed.unwrap_or(CompilerPolicy::Msc);
    if (ns.starts_with("pf2-") && parsed.is_none()) || requested.is_some_and(|want| want != policy) {
        return Err(Error::InvalidInput(format!("incompatible shader namespace {ns:?} for policy {requested:?}")));
    }
    Ok((policy, ns))
}

fn find_bundled_cache_dir(namespace: &str, primary_root: Option<&Path>) -> Option<PathBuf> {
    if let Some(bundle) = crate::precompiled::active() {
        return (namespace == bundle.namespace).then(|| bundle.root.join(namespace));
    }
    let primary_canon = primary_root.and_then(|p| std::fs::canonicalize(p).ok());
    for base in fallback_cache_roots() {
        if let Some(dir) = resolve_namespace_dir(&base, namespace) {
            if let Some(pc) = &primary_canon {
                if let Ok(bc) = std::fs::canonicalize(&base) {
                    if &bc == pc {
                        continue;
                    }
                }
            }
            return Some(dir);
        }
    }
    None
}

impl ShaderCache {
    pub fn new(config: CacheConfig, converter_fingerprint: &str) -> Self {
        let raw_ns = converter_fingerprint.replace(['/', ' '], "_");
        // Resolve against an existing converter directory in either the primary writable root
        // or a read-only bundled fallback root (e.g. `Contents/Resources/ShaderCache`) so
        // prewarmed caches from older mtime-keyed or bundled builds stay warm with zero misses.
        let resolved_ns = config
            .disk_dir
            .as_deref()
            .and_then(|d| resolve_namespace_dir(d, &raw_ns))
            .or_else(|| {
                fallback_cache_roots()
                    .into_iter()
                    .find_map(|base| resolve_namespace_dir(&base, &raw_ns))
            })
            .and_then(|p| p.file_name().and_then(|n| n.to_str()).map(String::from))
            .unwrap_or(raw_ns);
        let fallback_dir = find_bundled_cache_dir(&resolved_ns, config.disk_dir.as_deref());
        Self::with_dirs(config, resolved_ns, fallback_dir)
    }

    /// Isolate target-specific portable builds from host defaults, legacy
    /// namespace aliases and read-only playback caches. Individual keys also
    /// bind the request, generated MSL and exact producer identity.
    pub fn for_portable_target(
        config: CacheConfig,
        tools: &crate::spirv_metal::MetalToolchain,
    ) -> Result<Self, Error> {
        if source_compilation_disabled() {
            return Err(Error::Load("portable export requires an enabled build host".into()));
        }
        if tools.target().is_none() {
            return Err(Error::InvalidInput("portable export requires a deployment target".into()));
        }
        let namespace = format!("naga30-{:032x}", tools.fingerprint());
        Ok(Self::with_dirs(config, namespace, None))
    }

    fn with_dirs(config: CacheConfig, namespace: String, fallback_dir: Option<PathBuf>) -> Self {
        let fallback_namespace = fallback_dir
            .as_ref()
            .and_then(|d| d.file_name().and_then(|n| n.to_str()).map(String::from));
        Self {
            config,
            namespace,
            fallback_dir,
            fallback_namespace,
            fallback_keys: RwLock::default(),
            memory: RwLock::default(),
            memory_bytes: AtomicU64::new(0),
            inflight: Mutex::default(),
            failed: Mutex::default(),
            transient: Mutex::default(),
            reuse: OnceLock::new(),
            msl_reuse: OnceLock::new(),
            counters: Counters::default(),
        }
    }

    fn remember_fallback_key(&self, primary_key: u128, fallback_key: u128) {
        if primary_key == fallback_key {
            return;
        }
        if self.fallback_keys.read().unwrap().get(&primary_key) == Some(&fallback_key) {
            return;
        }
        self.fallback_keys.write().unwrap().insert(primary_key, fallback_key);
    }

    fn lookup_fallback_key(&self, primary_key: u128) -> Option<u128> {
        self.fallback_keys.read().unwrap().get(&primary_key).copied()
    }

    pub fn config(&self) -> &CacheConfig {
        &self.config
    }

    /// Resolved cache namespace (matched to an existing primary or fallback converter directory
    /// when one shares the converter version+size prefix).
    pub fn namespace(&self) -> &str {
        &self.namespace
    }

    /// Read-only seed/fallback directory for this converter namespace, if present.
    pub fn fallback_dir(&self) -> Option<&Path> {
        self.fallback_dir.as_deref()
    }

    /// Converter namespace of [`Self::fallback_dir`], if present.
    pub fn fallback_namespace(&self) -> Option<&str> {
        self.fallback_namespace.as_deref()
    }

    /// Path of the disk entry for `key` (if the disk cache is enabled).
    pub fn entry_path(&self, key: u128) -> Option<PathBuf> {
        let hex = format!("{key:032x}");
        self.config.disk_dir.as_ref().map(|d| d.join(&self.namespace).join(&hex[..2]).join(format!("{hex}.aw2s")))
    }

    fn fallback_entry_path(&self, key: u128) -> Option<PathBuf> {
        let hex = format!("{key:032x}");
        self.fallback_dir.as_ref().map(|d| d.join(&hex[..2]).join(format!("{hex}.aw2s")))
    }

    /// True if `key` is already cached in memory, in the primary disk cache, or in the
    /// read-only fallback cache (under the same namespace key).
    pub fn has_cached_entry(&self, key: u128) -> bool {
        self.memory.read().unwrap().contains_key(&key)
            || self.entry_path(key).is_some_and(|p| p.exists())
            || self.fallback_entry_path(key).is_some_and(|p| p.exists())
    }

    /// True if `fallback_key` exists on disk inside [`Self::fallback_dir`].
    pub fn has_fallback_entry(&self, fallback_key: u128) -> bool {
        self.fallback_entry_path(fallback_key).is_some_and(|p| p.exists())
    }

    pub fn stats(&self) -> CacheStats {
        let c = &self.counters;
        CacheStats {
            memory_hits: c.memory_hits.load(Relaxed),
            disk_hits: c.disk_hits.load(Relaxed),
            compiles: c.compiles.load(Relaxed),
            compile_failures: c.compile_failures.load(Relaxed),
            stage_reuses: c.stage_reuses.load(Relaxed),
            native_probes: c.native_probes.load(Relaxed),
            native_probe_hits: c.native_probe_hits.load(Relaxed),
            negative_hits: c.negative_hits.load(Relaxed),
            dedup_waits: c.dedup_waits.load(Relaxed),
            disk_bytes_read: c.disk_bytes_read.load(Relaxed),
            disk_bytes_written: c.disk_bytes_written.load(Relaxed),
            disk_errors: c.disk_errors.load(Relaxed),
            compile_nanos: c.compile_nanos.load(Relaxed),
        }
    }

    /// Drops all in-memory entries and remembered failures (disk is untouched).
    pub fn clear_memory(&self) {
        if let Some(reuse) = self.reuse.get() {
            reuse.clear();
        }
        if let Some(libraries) = self.msl_reuse.get() {
            libraries.clear();
        }
        {
            let mut memory = self.memory.write().unwrap();
            memory.clear();
            self.memory_bytes.store(0, Relaxed);
        }
        self.failed.lock().unwrap().clear();
        self.transient.lock().unwrap().clear();
    }

    /// Returns the entry for `key`, loading it from disk or running `compile` (exactly once per
    /// key across concurrent callers).
    pub fn get_or_compile(
        &self,
        key: u128,
        compile: impl FnOnce() -> Result<CompiledShader, Error>,
    ) -> Result<Arc<CompiledShader>, Error> {
        self.get_or_compile_with_fallback_key(key, None, compile)
    }

    fn insert_memory(&self, key: u128, s: &Arc<CompiledShader>) {
        let sz = s.metallib.len() as u64;
        let mut mem = self.memory.write().unwrap();
        if mem.contains_key(&key) {
            return;
        }
        if self.memory_bytes.load(Relaxed) + sz <= self.config.memory_limit_bytes {
            self.memory_bytes.fetch_add(sz, Relaxed);
            mem.insert(key, s.clone());
        }
    }

    fn lookup_only(&self, key: u128, fallback_key: Option<u128>) -> Option<Arc<CompiledShader>> {
        if let Some(hit) = self.memory.read().unwrap().get(&key) {
            self.counters.memory_hits.fetch_add(1, Relaxed);
            return Some(hit.clone());
        }
        let shader = self.try_load_from_disk(key, fallback_key)?;
        self.insert_memory(key, &shader);
        Some(shader)
    }

    /// Like [`Self::get_or_compile`], additionally probing [`Self::fallback_dir`] under
    /// `fallback_key` when the bundled fallback cache uses a sibling converter namespace (e.g.
    /// `ir4.0.1-uuid-*` seeding `ir4.0.1-<size>-<mtime>`).
    pub fn get_or_compile_with_fallback_key(
        &self,
        key: u128,
        fallback_key: Option<u128>,
        compile: impl FnOnce() -> Result<CompiledShader, Error>,
    ) -> Result<Arc<CompiledShader>, Error> {
        self.get_or_build(key, fallback_key, || self.compile_and_store(key, compile))
    }

    // Exact hits and failures always take precedence over sharing build work.
    fn get_or_build(
        &self,
        key: u128,
        fallback_key: Option<u128>,
        build: impl FnOnce() -> Result<Arc<CompiledShader>, Error>,
    ) -> Result<Arc<CompiledShader>, Error> {
        // Cache-only callers (background warm hydration / strict archive verification) never share
        // `self.inflight` with normal callers, so a cache-only miss on a missing or corrupt disk
        // entry can never leak into a concurrent normal pipeline compile.
        if build_disabled() {
            return self.lookup_only(key, fallback_key).ok_or_else(|| Error::Load(format!(
                "shader cache-only miss for key {key:032x} (namespace={})",
                self.namespace
            )));
        }
        if let Some(hit) = self.memory.read().unwrap().get(&key) {
            self.counters.memory_hits.fetch_add(1, Relaxed);
            return Ok(hit.clone());
        }
        if let Some(e) = self.failed.lock().unwrap().get(&key) {
            self.counters.negative_hits.fetch_add(1, Relaxed);
            return Err(e.clone());
        }
        let cell = {
            let mut inflight = self.inflight.lock().unwrap();
            // Re-check under the lock: a finishing thread inserts into memory before
            // removing its in-flight cell.
            if let Some(hit) = self.memory.read().unwrap().get(&key) {
                self.counters.memory_hits.fetch_add(1, Relaxed);
                return Ok(hit.clone());
            }
            inflight.entry(key).or_default().clone()
        };
        let mut ran = false;
        let result = cell
            .get_or_init(|| {
                ran = true;
                self.load_or_compile(key, fallback_key, build)
            })
            .clone();
        if ran {
            match &result {
                Ok(s) => {
                    self.transient.lock().unwrap().remove(&key);
                    self.insert_memory(key, s);
                }
                Err(e) if is_deterministic(e) => {
                    self.failed.lock().unwrap().insert(key, e.clone());
                }
                Err(e) => {
                    // Helper crash or timeout, I/O, or Metal: this may be transient (a worker killed
                    // for another reason, a full disk), so retry once. The second failure is
                    // remembered so an input that reliably crashes the converter doesn't keep
                    // taking down workers.
                    let mut t = self.transient.lock().unwrap();
                    let n = t.entry(key).or_default();
                    *n += 1;
                    if *n > TRANSIENT_RETRIES {
                        t.remove(&key);
                        self.failed.lock().unwrap().insert(key, e.clone());
                    }
                }
            }
            self.inflight.lock().unwrap().remove(&key);
        } else {
            self.counters.dedup_waits.fetch_add(1, Relaxed);
        }
        result
    }

    /// Reads and decodes a disk entry; corrupt entries are removed.
    fn read_disk<T>(&self, path: &Path, decode: impl Fn(&[u8]) -> Result<T, Error>) -> Option<T> {
        match std::fs::read(path) {
            Ok(bytes) => match decode(&bytes) {
                Ok(v) => {
                    self.counters.disk_bytes_read.fetch_add(bytes.len() as u64, Relaxed);
                    Some(v)
                }
                Err(e) => {
                    log::warn!(target: "shaders", "corrupt cache entry {}: {e}", path.display());
                    self.counters.disk_errors.fetch_add(1, Relaxed);
                    let _ = std::fs::remove_file(path);
                    None
                }
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => {
                log::warn!(target: "shaders", "cache read {}: {e}", path.display());
                self.counters.disk_errors.fetch_add(1, Relaxed);
                None
            }
        }
    }

    fn write_disk(&self, path: &Path, bytes: &[u8]) {
        match write_atomic(path, bytes) {
            Ok(()) => {
                self.counters.disk_bytes_written.fetch_add(bytes.len() as u64, Relaxed);
            }
            Err(e) => {
                log::warn!(target: "shaders", "cache write {}: {e}", path.display());
                self.counters.disk_errors.fetch_add(1, Relaxed);
            }
        }
    }

    fn try_load_from_disk(&self, key: u128, fallback_key: Option<u128>) -> Option<Arc<CompiledShader>> {
        let path = self.entry_path(key);
        if let Some(path) = &path {
            if let Some(s) = self.read_disk(path, |b| decode_entry(b, key)) {
                self.counters.disk_hits.fetch_add(1, Relaxed);
                return Some(Arc::new(s));
            }
        }
        let fb_key = fallback_key.unwrap_or(key);
        if let Some(fb_path) = self.fallback_entry_path(fb_key) {
            if let Some((mut s, raw)) = self.read_disk(&fb_path, |b| Ok((decode_entry(b, fb_key)?, b.to_vec()))) {
                self.counters.disk_hits.fetch_add(1, Relaxed);
                if fb_key != key {
                    s.key = key;
                }
                if let Some(primary) = &path {
                    if primary != &fb_path && !primary.exists() {
                        if fb_key != key {
                            let _ = write_atomic(primary, &encode_entry(&s));
                        } else {
                            let _ = write_atomic(primary, &raw);
                        }
                    }
                }
                return Some(Arc::new(s));
            }
        }
        None
    }

    fn load_or_compile(
        &self,
        key: u128,
        fallback_key: Option<u128>,
        build: impl FnOnce() -> Result<Arc<CompiledShader>, Error>,
    ) -> Result<Arc<CompiledShader>, Error> {
        let path = self.entry_path(key);
        let failure_path = path.as_ref().map(|p| p.with_extension("aw2e"));
        if let Some(s) = self.try_load_from_disk(key, fallback_key) {
            return Ok(s);
        }
        let fb_key = fallback_key.unwrap_or(key);
        if let Some(fb_path) = self.fallback_entry_path(fb_key) {
            let fb_fail = fb_path.with_extension("aw2e");
            if let Some(e) = self.read_disk(&fb_fail, |b| decode_failure(b, fb_key)) {
                self.counters.negative_hits.fetch_add(1, Relaxed);
                return Err(e);
            }
        }
        if let Some(fp) = &failure_path {
            if let Some(e) = self.read_disk(fp, |b| decode_failure(b, key)) {
                self.counters.negative_hits.fetch_add(1, Relaxed);
                return Err(e);
            }
        }
        build().inspect_err(|e| {
            if let Some(fp) = failure_path.as_ref().filter(|_| is_deterministic(e)) {
                self.write_disk(fp, &encode_failure(key, e));
            }
        })
    }

    fn compile_and_store(
        &self,
        key: u128,
        compile: impl FnOnce() -> Result<CompiledShader, Error>,
    ) -> Result<Arc<CompiledShader>, Error> {
        let t = Instant::now();
        let result = compile();
        self.counters.compile_nanos.fetch_add(t.elapsed().as_nanos() as u64, Relaxed);
        self.counters.compiles.fetch_add(1, Relaxed);
        if result.is_err() {
            self.counters.compile_failures.fetch_add(1, Relaxed);
        }
        result.map(|s| self.store(key, s))
    }

    fn store(&self, key: u128, mut s: CompiledShader) -> Arc<CompiledShader> {
        s.key = key;
        if let Some(path) = self.entry_path(key) {
            self.write_disk(&path, &encode_entry(&s));
        }
        Arc::new(s)
    }
}

/// Retries granted to a key after a non-deterministic failure before it's negative-cached.
const TRANSIENT_RETRIES: u32 = 1;

/// Failures that are a pure function of the request (safe to cache on disk and in memory).
fn is_deterministic(e: &Error) -> bool {
    matches!(e, Error::Convert { .. } | Error::InvalidInput(_) | Error::Unsupported(_) | Error::StageMismatch { .. })
}

pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let dir = path.parent().unwrap();
    let tmp = dir.join(format!(".tmp-{}-{}", std::process::id(), SEQ.fetch_add(1, Relaxed)));
    if let Err(e) = std::fs::write(&tmp, bytes) {
        if e.kind() == std::io::ErrorKind::NotFound {
            std::fs::create_dir_all(dir)?;
            std::fs::write(&tmp, bytes)?;
        } else {
            return Err(e);
        }
    }
    std::fs::rename(&tmp, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

/// Version 3 stores the producer, stage, function name, reflection and library.
/// Version 4 extends it with typed native bindings. Both cover the complete
/// header, key and body with the trailing 128-bit checksum.
/// Decoding is pure Rust, so disk hits never need the converter.
pub(crate) fn encode_entry(s: &CompiledShader) -> Vec<u8> {
    let mut w = Writer::with_capacity(s.metallib.len() + s.reflection.json.len() + 512);
    w.buf.extend_from_slice(if s.native_bindings.is_some() { BINDINGS_MAGIC } else { FILE_MAGIC });
    w.u128(s.key);
    wire::put_shader(&mut w, s);
    let h = hash128(&w.buf);
    w.u128(h);
    w.buf
}

pub(crate) fn decode_entry(b: &[u8], key: u128) -> Result<CompiledShader, Error> {
    let bad = |m: &str| Error::Io(format!("cache entry: {m}"));
    let version = entry_version(b).ok_or_else(|| bad("bad magic"))?;
    if b.len() < 8 + 16 + 16 {
        return Err(bad("truncated header"));
    }
    let (body, tail) = b.split_at(b.len() - 16);
    if hash128(body).to_le_bytes() != tail {
        return Err(bad("checksum mismatch"));
    }
    let mut r = Reader::new(&body[8..]);
    if r.u128()? != key {
        return Err(bad("key mismatch"));
    }
    let s = if b.starts_with(LEGACY_MAGIC) {
        wire::get_shader_body(&mut r, key, crate::ShaderProducer::Unrecorded)?
    } else {
        wire::get_shader(&mut r, key)?
    };
    if (version == 4) != s.native_bindings.is_some() {
        return Err(bad("native binding version mismatch"));
    }
    if r.remaining() != 0 {
        return Err(bad("trailing bytes"));
    }
    Ok(s)
}

/// Bump the version when the compile front end changes so that an input which used to fail
/// may now succeed: 02 took entry points from DXIL bitcode when PSV0 has no name, 03 converts
/// SM4/SM5 DXBC through dxilconv. Older failure entries are then dropped and retried, while
/// converted shaders stay cached.
const FAILURE_MAGIC: &[u8; 8] = b"AW2SHE03";

/// Failure entry (`.aw2e`): magic, key, [`wire::put_error`], trailing XXH128.
fn encode_failure(key: u128, e: &Error) -> Vec<u8> {
    let mut w = Writer::default();
    w.buf.extend_from_slice(FAILURE_MAGIC);
    w.u128(key);
    wire::put_error(&mut w, e);
    let h = hash128(&w.buf);
    w.u128(h);
    w.buf
}

fn decode_failure(b: &[u8], key: u128) -> Result<Error, Error> {
    let bad = |m: &str| Error::Io(format!("cache failure entry: {m}"));
    if b.len() >= 8 && b[..6] == FAILURE_MAGIC[..6] && &b[..8] != FAILURE_MAGIC {
        return Err(bad("stale (recorded by an older front end); retrying"));
    }
    if b.len() < 8 + 16 + 16 || &b[..8] != FAILURE_MAGIC {
        return Err(bad("bad magic"));
    }
    let (body, tail) = b.split_at(b.len() - 16);
    if hash128(body).to_le_bytes() != tail {
        return Err(bad("checksum mismatch"));
    }
    let mut r = Reader::new(&body[8..]);
    if r.u128()? != key {
        return Err(bad("key mismatch"));
    }
    wire::get_error(&mut r)
}

// ---- pipeline front end ----------------------------------------------------------------------

/// Where conversions run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackendKind {
    /// Run the selected compiler in this process.
    InProcess,
    /// `dxil-metald` worker processes (crash isolation; native arm64 from the x86_64 loader).
    Helper,
    /// Precompiled `.aw2s` cache-only mode: zero Metal Shader Converter calls (pure-Rust root
    /// signatures + disk/bundled shader cache). Default on iOS where `libmetalirconverter.dylib`
    /// is unavailable; misses fail honestly with [`Error::Load`].
    CacheOnly,
}

impl BackendKind {
    /// `PORT_SHADER_BACKEND` / `AW2_SHADER_BACKEND` = `inprocess` | `helper` | `cache-only` | `auto` (default).
    /// `auto` uses `cache-only` on iOS, otherwise the helper when found, else in-process.
    /// Only explicit MSC mode can fall back to a legacy cache when the converter is absent.
    pub fn from_env() -> Option<Self> {
        let raw = std::env::var("PORT_SHADER_BACKEND")
            .or_else(|_| std::env::var("AW2_SHADER_BACKEND"))
            .ok();
        match raw.as_deref() {
            Some("inprocess" | "in-process" | "local") => Some(Self::InProcess),
            Some("helper" | "remote") => Some(Self::Helper),
            Some("cache-only" | "cacheonly" | "cache" | "precompiled") => Some(Self::CacheOnly),
            _ => None,
        }
    }
}

enum Backend {
    InProcess(Arc<DirectCompiler>),
    Helper(crate::helper::HelperClient),
    CacheOnly,
}

/// The production entry point: root signature creation (deduplicated) and cached compilation.
pub struct ShaderPipeline {
    cache: ShaderCache,
    root_signatures: Mutex<HashMap<u128, Arc<RootSignature>>>,
    fingerprint: String,
    backend: Backend,
    // Some whole-link operations cannot travel over the stage worker protocol.
    local_compiler: Mutex<Option<Arc<DirectCompiler>>>,
    policy: CompilerPolicy,
    manifest: RwLock<Option<Arc<crate::manifest::ManifestWriter>>>,
}

impl ShaderPipeline {
    /// Check player policy without initializing a compiler or probing its tools.
    /// Includes thread-local library and device-archive verification scopes.
    pub fn requires_precompiled() -> bool {
        source_compilation_disabled()
    }

    /// Open the in-process native compiler for PORT_SHADER_TARGET and an
    /// isolated output root. Do not consult user or app caches, discover a
    /// helper, or record new requests while replaying a portable capture.
    /// Exporters should read back every required entry before publication,
    /// since normal cache writes are best effort.
    pub fn for_native_export(root: &Path) -> Result<Self, Error> {
        if Self::requires_precompiled() {
            return Err(Error::Load("native export requires an enabled build host".into()));
        }
        let compiler = DirectCompiler::open(CompilerPolicy::Native)?;
        let config = CacheConfig { disk_dir: Some(root.to_owned()), memory_limit_bytes: 0 };
        Ok(Self::native_export(config, compiler))
    }

    /// Reuse a resolved deployment toolchain for an offline native batch.
    /// The caller chooses the target locally, without changing other threads'
    /// compiler policy, helper configuration, or deployment target.
    pub fn for_native_target(
        config: CacheConfig,
        tools: &crate::spirv_metal::MetalToolchain,
    ) -> Result<Self, Error> {
        Ok(Self::native_export(config, DirectCompiler::for_native_tools(tools)?))
    }

    fn native_export(config: CacheConfig, compiler: DirectCompiler) -> Self {
        let cache = ShaderCache::with_dirs(config, compiler.fingerprint().to_owned(), None);
        Self::from_parts(cache, CompilerPolicy::Native, Backend::InProcess(Arc::new(compiler)))
    }

    /// Opens the cache with the backend chosen by [`BackendKind::from_env`] (or `auto`).
    pub fn new(config: CacheConfig) -> Result<Self, Error> {
        match BackendKind::from_env() {
            Some(kind) => Self::with_backend(config, kind),
            None if build_disabled() => Self::with_backend(config, BackendKind::CacheOnly),
            // Under `native` policy translation is pure Rust and `metal` already runs
            // out-of-process; running in-process avoids spawning helper workers (each
            // repeating toolchain discovery) and keeps `MslReuse` available.
            None if CompilerPolicy::from_env().ok() != Some(CompilerPolicy::Native)
                && crate::helper::find_helper().is_some() =>
            {
                Self::with_backend(config.clone(), BackendKind::Helper).or_else(|e| {
                    log::warn!(target: "shaders", "{e}; converting in-process");
                    Self::open_inprocess_or_cache_only(config)
                })
            }
            None => Self::open_inprocess_or_cache_only(config),
        }
    }

    fn open_inprocess_or_cache_only(config: CacheConfig) -> Result<Self, Error> {
        match Self::with_backend(config.clone(), BackendKind::InProcess) {
            Ok(p) => Ok(p),
            Err(e) => {
                // Auto-discovery predates target-specific builds. A failed
                // native build (including a stale approval list) must never
                // silently open some other target's precompiled namespace.
                if CompilerPolicy::from_env()? != CompilerPolicy::Msc
                    || std::env::var_os("PORT_SHADER_SELECTION").is_some()
                {
                    return Err(e);
                }
                let cached = Self::with_backend(config, BackendKind::CacheOnly);
                match cached {
                    Ok(p) if p.fingerprint != "cache-only" => {
                        log::warn!(target: "shaders", "{e}; using precompiled {} in cache-only mode", p.fingerprint);
                        Ok(p)
                    }
                    _ => Err(e),
                }
            }
        }
    }

    /// Choose execution independently of PORT_SHADER_COMPILER. Cache-only players
    /// can inherit the policy from a sealed namespace when none was requested.
    pub fn with_backend(config: CacheConfig, kind: BackendKind) -> Result<Self, Error> {
        let policy = std::env::var_os("PORT_SHADER_COMPILER")
            .map(|_| CompilerPolicy::from_env()).transpose()?;
        Self::open(config, kind, policy)
    }

    /// Explicit policy for offline comparisons and callers that need more than
    /// one producer in a process. Each pipeline owns its own cache identity.
    pub fn with_policy(config: CacheConfig, kind: BackendKind, policy: CompilerPolicy) -> Result<Self, Error> {
        Self::open(config, kind, Some(policy))
    }

    fn open(config: CacheConfig, kind: BackendKind, requested: Option<CompilerPolicy>) -> Result<Self, Error> {
        if crate::vulkan_bundle::active().is_some() && crate::precompiled::active().is_none() {
            return Err(Error::Load("this Vulkan-only app has no Direct3D shader inventory".into()));
        }
        if build_disabled() && kind != BackendKind::CacheOnly {
            return Err(Error::Load("this player requires cache-only shader execution".into()));
        }
        let policy = requested.unwrap_or_default();
        match kind {
            BackendKind::InProcess => {
                let compiler = DirectCompiler::open(policy)?;
                let cache = ShaderCache::new(config, compiler.fingerprint());
                Ok(Self::from_parts(cache, policy, Backend::InProcess(Arc::new(compiler))))
            }
            BackendKind::Helper => {
                let exe = crate::helper::find_helper()
                    .ok_or_else(|| Error::Helper(format!("{} not found (set PORT_SHADERD or AW2_SHADERD)", crate::helper::HELPER_NAME)))?;
                let workers = std::env::var("PORT_SHADERD_WORKERS")
                    .or_else(|_| std::env::var("AW2_SHADERD_WORKERS"))
                    .ok()
                    .and_then(|v| v.parse().ok())
                    .unwrap_or_else(|| std::thread::available_parallelism().map_or(4, |n| n.get()));
                Self::helper_pipeline(config, &exe, workers, policy)
            }
            BackendKind::CacheOnly => {
                let (policy, ns) = precompiled_profile(&config, requested)?;
                Ok(Self::from_parts(ShaderCache::new(config, &ns), policy, Backend::CacheOnly))
            }
        }
    }

    fn from_parts(cache: ShaderCache, policy: CompilerPolicy, backend: Backend) -> Self {
        let fingerprint = cache.namespace().to_owned();
        log::info!(target: "shaders", "shader compiler {} (namespace={fingerprint}, fallback={:?})",
            policy.as_str(), cache.fallback_dir());
        Self {
            cache, root_signatures: Mutex::default(), fingerprint, backend, policy,
            local_compiler: Mutex::default(), manifest: RwLock::default(),
        }
    }

    /// Helper backend with an explicit `dxil-metald` path and worker limit.
    pub fn with_helper(config: CacheConfig, exe: &Path, max_workers: usize) -> Result<Self, Error> {
        Self::helper_pipeline(config, exe, max_workers, CompilerPolicy::from_env()?)
    }

    fn helper_pipeline(config: CacheConfig, exe: &Path, max_workers: usize, policy: CompilerPolicy) -> Result<Self, Error> {
        if build_disabled() {
            return Err(Error::Load("this player cannot start a shader helper".into()));
        }
        let client = crate::helper::HelperClient::connect_with_policy(exe, max_workers, policy)?;
        let cache = ShaderCache::new(config, client.fingerprint());
        Ok(Self::from_parts(cache, policy, Backend::Helper(client)))
    }

    pub fn policy(&self) -> CompilerPolicy {
        self.policy
    }

    /// The helper client (for diagnostics), if this pipeline uses one.
    pub fn helper(&self) -> Option<&crate::helper::HelperClient> {
        match &self.backend {
            Backend::InProcess(_) | Backend::CacheOnly => None,
            Backend::Helper(c) => Some(c),
        }
    }

    /// Process-wide pipeline configured from the environment ([`CacheConfig::from_env`],
    /// [`BackendKind::from_env`]).
    pub fn global() -> Result<&'static ShaderPipeline, Error> {
        // A temporary strict lookup must not choose the process-wide backend
        // for future builders (or cache a failed attempt to initialize one).
        if is_cache_only_mode() && GLOBAL_PIPELINE.get().is_none()
            && !cfg!(target_os = "ios") && crate::precompiled::active().is_none()
            && BackendKind::from_env() != Some(BackendKind::CacheOnly)
        {
            return Err(Error::Load("open the shader pipeline before a cache-only lookup".into()));
        }
        GLOBAL_PIPELINE
            .get_or_init(|| {
                let p = ShaderPipeline::new(CacheConfig::from_env())?;
                if p.backend() != BackendKind::CacheOnly {
                    p.set_manifest(crate::manifest::ManifestWriter::global());
                }
                Ok(p)
            })
            .as_ref()
            .map_err(Clone::clone)
    }

    /// Drops in-memory metallib buffers from the process-wide [`ShaderCache`] if it has
    /// already been initialized (disk cache is untouched). Safe under memory pressure.
    pub fn trim_memory_if_initialized() -> u64 {
        if let Some(Ok(p)) = GLOBAL_PIPELINE.get() {
            let before = p.cache.memory_bytes.load(Relaxed);
            p.cache.clear_memory();
            return before;
        }
        0
    }

    /// Observe an already resolved backend (including an automatic fallback
    /// to cache-only) without initializing MSC or its helper.
    pub fn backend_if_initialized() -> Option<BackendKind> {
        GLOBAL_PIPELINE.get().and_then(|r| r.as_ref().ok()).map(Self::backend)
    }

    /// Snapshot Tier-1 shader cache stats if the global pipeline has been initialized
    /// (never spawns `dxil-metald` or loads the converter lazily).
    pub fn stats_if_initialized() -> Option<CacheStats> {
        GLOBAL_PIPELINE.get().and_then(|r| r.as_ref().ok()).map(|p| p.stats())
    }

    /// Records every [`compile`](Self::compile) request into `manifest` (for
    /// `dxil-metal prewarm --manifest`). [`global`](Self::global) enables this from the
    /// environment ([`crate::manifest::ManifestWriter::from_env`]).
    pub fn set_manifest(&self, manifest: Option<Arc<crate::manifest::ManifestWriter>>) {
        *self.manifest.write().unwrap() = manifest;
    }
    pub fn manifest(&self) -> Option<Arc<crate::manifest::ManifestWriter>> {
        self.manifest.read().unwrap().clone()
    }

    pub fn backend(&self) -> BackendKind {
        match self.backend {
            Backend::InProcess(_) => BackendKind::InProcess,
            Backend::Helper(_) => BackendKind::Helper,
            Backend::CacheOnly => BackendKind::CacheOnly,
        }
    }
    pub fn cache(&self) -> &ShaderCache {
        &self.cache
    }
    pub fn stats(&self) -> CacheStats {
        self.cache.stats()
    }
    /// Exact compiler namespace used by this pipeline, including the policy
    /// and build tool identities for native or mixed output.
    pub fn converter_fingerprint(&self) -> &str {
        &self.fingerprint
    }

    /// `ID3D12Device::CreateRootSignature`: parses the blob (DXBC container with RTS0, or bare
    /// RTS0) and returns a shared root signature; identical signatures are deduplicated.
    /// Only explicit in-process MSC eagerly validates through the converter.
    /// All other modes compute the layout in Rust and defer any reference object.
    pub fn root_signature(&self, blob: &[u8]) -> Result<Arc<RootSignature>, Error> {
        let desc = crate::RootSignatureDesc::from_blob(blob)?;
        let h = desc.canonical_hash();
        if let Some(rs) = self.root_signatures.lock().unwrap().get(&h) {
            return Ok(rs.clone());
        }
        let rs = match self.backend {
            Backend::InProcess(_) if self.policy == CompilerPolicy::Msc && !build_disabled() => RootSignature::new(desc)?,
            _ => RootSignature::new_deferred(desc),
        };
        Ok(self.root_signatures.lock().unwrap().entry(h).or_insert(rs).clone())
    }

    /// Cached compile.
    pub fn compile(&self, req: &CompileRequest) -> Result<Arc<CompiledShader>, Error> {
        self.compile_routed(req, None, || Ok(Route::Default))
    }

    /// Resolve the group before lookup, but run capability analysis only on
    /// an actual build miss. A sealed cache requires no importer or toolchain.
    fn compile_routed(
        &self,
        req: &CompileRequest,
        group: Option<u128>,
        route: impl FnOnce() -> Result<Route, Error>,
    ) -> Result<Arc<CompiledShader>, Error> {
        self.compile_variant(req, req.options, group, route)
    }

    // Geometry and tessellation need different Metal entry names on their two
    // routes. The group key commits to BOTH requests. Use the historical
    // request for exact lookup so a player need never
    // predict a compiler decision. Only a build miss needs the chosen options.
    fn compile_variant(
        &self,
        req: &CompileRequest,
        native_options: &CompileOptions,
        group: Option<u128>,
        route: impl FnOnce() -> Result<Route, Error>,
    ) -> Result<Arc<CompiledShader>, Error> {
        if req.entry_point == Some("") {
            return Err(Error::InvalidInput("empty entry point name".into()));
        }
        // A common renderer request can carry linked native options. Keep
        // historical MSC capture, worker frames and cache identity unchanged.
        let reference = (self.policy == CompilerPolicy::Msc)
            .then(|| req.options.reference_options())
            .flatten();
        let req = &CompileRequest {
            options: reference.as_ref().unwrap_or(req.options),
            ..*req
        };
        let dxil_hash = hash128(req.dxil);
        let fp64_lower = crate::bitcode::needs_fp64_lowering_for_hash(dxil_hash, req.dxil);
        // Only a pipeline recipe can reconstruct a mixed group key. Recording a
        // standalone request here invents an ungrouped key that nobody built.
        // Independent calls to compile() still record their own request, even
        // when exactly the same input also occurs in a linked group.
        if group.is_none() && self.backend() != BackendKind::CacheOnly && !build_disabled() {
            if let Some(m) = self.manifest.read().unwrap().as_ref() {
                if let Err(e) = m.record_with_dxil_hash(req, dxil_hash, fp64_lower) {
                    log::warn!(target: "shaders", "shader manifest: {e}");
                }
            }
        }
        let mut key = req.cache_key_with_dxil_hash(dxil_hash, fp64_lower, &self.fingerprint);
        if let Some(group) = group {
            debug_assert_eq!(self.policy, CompilerPolicy::PreferNative);
            key = group_stage_key(group, key);
        }
        let fb_ns = self
            .cache
            .fallback_namespace()
            .filter(|&ns| ns != self.fingerprint.as_str());
        let mut fb_key = fb_ns.map(|ns| req.cache_key_with_dxil_hash(dxil_hash, fp64_lower, ns));
        // Non-library shaders prewarmed via `rfx`/`pe` pass `Some(entry_point)`, whereas runtime
        // `compile_stage` passes `None`. Check the explicit entry-point key if `None` is not cached
        // (checking memory, primary disk cache, AND read-only bundled fallback cache).
        if self.policy == CompilerPolicy::Msc && req.entry_point.is_none()
            && !self.cache.has_cached_entry(key)
            && !fb_key.is_some_and(|fk| self.cache.has_fallback_entry(fk))
        {
            if let Ok(c) = crate::dxbc::Container::parse(req.dxil) {
                if c.program().is_none_or(|p| p.kind != crate::dxbc::ProgramKind::Library) {
                    let ep = c.entry_point().unwrap_or_else(|| "main".to_string());
                    let alt_req = CompileRequest { entry_point: Some(&ep), ..*req };
                    let alt = alt_req.cache_key_with_dxil_hash(dxil_hash, fp64_lower, &self.fingerprint);
                    let alt_fb = fb_ns.map(|ns| alt_req.cache_key_with_dxil_hash(dxil_hash, fp64_lower, ns));
                    if self.cache.has_cached_entry(alt)
                        || alt_fb.is_some_and(|fk| self.cache.has_fallback_entry(fk))
                    {
                        key = alt;
                        fb_key = alt_fb;
                    }
                }
            }
        }
        // The expected stage is not part of the key (it doesn't change the output): compile
        // without it and check afterwards, so cache hits are checked too and a mismatching
        // request can't poison the negative cache for correct ones.
        if let Some(fk) = fb_key {
            self.cache.remember_fallback_key(key, fk);
        }
        let build = || {
            let route = route()?;
            let options = if route == Route::Native { native_options } else { req.options };
            if self.policy == CompilerPolicy::PreferNative {
                return self.build_mixed(key, &CompileRequest { options, ..*req }, route);
            }
            let inner = CompileRequest { expected_stage: None, options, ..*req };
            self.cache.compile_and_store(key, || match &self.backend {
                Backend::InProcess(compiler) => compiler.compile(&inner, route, self.cache.msl_reuse.get()),
                Backend::Helper(c) => c.compile_routed(&inner, key, route),
                Backend::CacheOnly => Err(Error::Load("cannot build a shader in cache-only mode".into())),
            })
        };
        if let Some(hit) = self.cache.memory.read().unwrap().get(&key).cloned() {
            self.cache.counters.memory_hits.fetch_add(1, Relaxed);
            if !self.policy.accepts(hit.producer) {
                return Err(Error::Io(format!("shader {key:032x} was built by {}, incompatible with {}",
                    hit.producer.as_str(), self.policy.as_str())));
            }
            return match req.expected_stage {
                Some(want) if want != hit.stage => Err(Error::StageMismatch { expected: want, actual: hit.stage }),
                _ => Ok(hit),
            };
        }
        let s = match &self.backend {
            Backend::InProcess(_) | Backend::Helper(_) =>
                self.cache.get_or_build(key, fb_key, build),
            Backend::CacheOnly => self.cache.lookup_only(key, fb_key).ok_or_else(|| Error::Load(format!(
                "precompiled shader cache miss for key {key:032x} (namespace={}, stage={:?}, entry={:?}, input={dxil_hash:032x}). Record this variant and rebuild the shader bundle",
                self.fingerprint, req.expected_stage, req.entry_point
            ))),
        }?;
        if !self.policy.accepts(s.producer) {
            return Err(Error::Io(format!("shader {key:032x} was built by {}, incompatible with {}",
                s.producer.as_str(), self.policy.as_str())));
        }
        if let Err(e) = provenance::check(req.dxil, &s) {
            self.cache.memory.write().unwrap().remove(&key);
            return Err(e);
        }
        match req.expected_stage {
            Some(want) if want != s.stage => Err(Error::StageMismatch { expected: want, actual: s.stage }),
            _ => Ok(s),
        }
    }

    /// Convenience: compile `dxil` as `stage` against `root_signature`.
    pub fn compile_stage(
        &self,
        stage: ShaderStage,
        dxil: &[u8],
        root_signature: Option<&RootSignature>,
        options: &CompileOptions,
    ) -> Result<Arc<CompiledShader>, Error> {
        self.compile(&CompileRequest::new(dxil, root_signature, options).stage(stage))
    }

    fn stage_in_key(
        vertex_key: u128,
        layout: &[InputElement],
        options: &CompileOptions,
        fingerprint: &str,
    ) -> u128 {
        let mut k = KeyHasher::new("dxil-metal/stage-in/v1");
        k.u128(vertex_key);
        for e in layout {
            k.bytes(e.semantic_name.as_bytes()).u32(e.semantic_index).u32(e.format).u32(e.input_slot);
            k.u32(e.aligned_byte_offset).u32(e.input_slot_class).u32(e.instance_data_step_rate);
        }
        options.hash_into(&mut k);
        k.bytes(fingerprint.as_bytes());
        k.finish()
    }

    /// Cached stage-in function synthesis for a vertex shader compiled with
    /// `StageInMode::SeparateFunction`.
    pub fn stage_in(&self, vertex: &CompiledShader, layout: &[InputElement], options: &CompileOptions) -> Result<Arc<CompiledShader>, Error> {
        if self.policy == CompilerPolicy::Native || vertex.producer.is_native() {
            return Err(Error::Unsupported("MSC stage-in synthesis for a native vertex shader".into()));
        }
        let key = Self::stage_in_key(vertex.key, layout, options, &self.fingerprint);
        let mixed = self.policy == CompilerPolicy::PreferNative;
        if mixed && vertex.producer != crate::ShaderProducer::Msc {
            return Err(Error::InvalidInput("mixed stage-in requires an MSC vertex shader".into()));
        }
        let validate = |s: &CompiledShader| {
            if mixed && (s.producer != crate::ShaderProducer::Msc || s.stage != ShaderStage::StageIn
                || s.native_bindings.is_some())
            {
                return Err(Error::Io(format!("invalid MSC stage-in artifact for {key:032x}")));
            }
            Ok(())
        };
        let fb_key = self
            .cache
            .fallback_namespace()
            .filter(|&ns| ns != self.fingerprint.as_str())
            .and_then(|ns| {
                let vs_fb_key = self.cache.lookup_fallback_key(vertex.key)?;
                Some(Self::stage_in_key(vs_fb_key, layout, options, ns))
            });
        let shader = match &self.backend {
            Backend::InProcess(_) | Backend::Helper(_) => self.cache.get_or_build(key, fb_key, || {
                let compile = || match &self.backend {
                    Backend::InProcess(_) => stage_in_shader(vertex, layout, options, key),
                    Backend::Helper(c) => c.stage_in(vertex, layout, options, key),
                    Backend::CacheOnly => unreachable!(),
                };
                if mixed {
                    self.cache.build_shared(key, self.stage_in_work(vertex, layout, options), || {
                        let s = compile()?;
                        validate(&s)?;
                        Ok(s)
                    })
                } else {
                    self.cache.compile_and_store(key, compile)
                }
            }),
            Backend::CacheOnly => self.cache.lookup_only(key, fb_key).ok_or_else(|| Error::Load(format!(
                "precompiled stage-in cache miss for key {key:032x} (namespace={}; precompile on macOS with `dxil-metal prewarm`)",
                self.fingerprint
            ))),
        }?;
        validate(&shader)?;
        Ok(shader)
    }
}

#[cfg(test)]
mod cache_only_tests {
    use super::*;
    use crate::reflection::{ShaderReflection, ShaderStage, StageInfo};

    pub(super) fn dummy_compiled(key: u128, stage: ShaderStage, metallib: &[u8]) -> CompiledShader {
        CompiledShader {
            producer: crate::ShaderProducer::Msc,
            native_bindings: None,
            key,
            stage,
            function_name: "main".to_string(),
            metallib: metallib.to_vec(),
            reflection: ShaderReflection {
                stage,
                function_name: "main".to_string(),
                resources: Vec::new(),
                needs_function_constants: false,
                function_constants: Vec::new(),
                info: StageInfo::None,
                json: "{}".to_string(),
            },
        }
    }

    #[test]
    fn native_stage_hits_need_the_original_family_and_contract() {
        use crate::{native::NativeBindings as B, ShaderProducer as P};
        let source = include_bytes!("../tests/fixtures/entry_v2.vs.dxil");
        let mut s = dummy_compiled(7, ShaderStage::Vertex, b"MTLB_fixture");
        s.producer = P::NativeDxil;
        s.reflection.json.clear();
        assert!(provenance::check(source, &s).is_err());
        s.native_bindings = Some(B::Dxil(vec![]));
        provenance::check(source, &s).unwrap();
        s.reflection.function_name = "another_entry".into();
        assert!(provenance::check(source, &s).is_err());
        s.reflection.function_name = s.function_name.clone();
        s.producer = P::NativeDxbc;
        s.native_bindings = Some(B::Dxbc(vec![]));
        assert!(provenance::check(source, &s).is_err());
        s.producer = P::Msc;
        assert!(provenance::check(source, &s).is_err());
    }

    #[test]
    fn persisted_producer_and_legacy_entry_are_distinct() {
        use crate::ShaderProducer;
        let mut shader = dummy_compiled(7, ShaderStage::Compute, b"MTLB_fixture");
        shader.producer = ShaderProducer::NativeDxil;
        let bytes = encode_entry(&shader);
        assert_eq!(decode_entry(&bytes, 7).unwrap(), shader);

        // Reconstruct the old untagged body with its original magic and checksum.
        let mut old = bytes[..bytes.len() - 16].to_vec();
        old[..8].copy_from_slice(LEGACY_MAGIC);
        old.remove(24);
        old.extend_from_slice(&hash128(&old).to_le_bytes());
        shader.producer = ShaderProducer::Unrecorded;
        assert_eq!(decode_entry(&old, 7).unwrap(), shader);

        let mut invalid = bytes[..bytes.len() - 16].to_vec();
        invalid[24] = 0xff;
        invalid.extend_from_slice(&hash128(&invalid).to_le_bytes());
        assert!(decode_entry(&invalid, 7).is_err());
    }

    #[test]
    fn typed_requirements_survive_cache_and_reject_mismatched_headers() {
        use crate::native::NativeBindings;
        use crate::native_dxbc::{Binding, Location, Resource, Scalar};
        let mut shader = dummy_compiled(11, ShaderStage::Compute, b"MTLB_fixture");
        shader.producer = crate::ShaderProducer::NativeDxbc;
        shader.native_bindings = Some(NativeBindings::Dxbc(vec![Binding {
            counter: false,
            comparison: false,
            atomic: false,
            filter_samplers: None,
            class: crate::DescriptorRangeType::Uav,
            register: 3,
            resource: Resource::TypedBuffer(Scalar::Uint),
            location: Location::Table { offset: 8, index: 40 },
            read: true,
            write: true,
        }]));
        let bytes = encode_entry(&shader);
        assert_eq!(entry_version(&bytes), Some(4));
        assert_eq!(decode_entry(&bytes, 11).unwrap(), shader);
        for change in 0..4 {
            let mut invalid = bytes[..bytes.len() - 16].to_vec();
            match change {
                0 => invalid[..8].copy_from_slice(FILE_MAGIC),
                1 => invalid[24] = crate::ShaderProducer::Msc as u8,
                2 => *invalid.last_mut().unwrap() |= 0x80,
                _ => { invalid.pop(); }
            }
            invalid.extend_from_slice(&hash128(&invalid).to_le_bytes());
            assert!(decode_entry(&invalid, 11).is_err());
        }
    }

    #[test]
    fn native_namespaces_do_not_alias_sibling_builds() {
        let root = std::env::temp_dir().join(format!("dxil_native_ns_{}", std::process::id()));
        for policy in ["native", "mixed"] {
            let a = format!("pf2-{policy}-{:032x}", 1);
            let b = format!("pf2-{policy}-{:032x}", 2);
            std::fs::create_dir_all(root.join(&a)).unwrap();
            assert_eq!(resolve_namespace_dir(&root, &a), Some(root.join(&a)));
            assert_eq!(resolve_namespace_dir(&root, &b), None);
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn precompiled_index_requires_exact_shaders_recipes_and_game() {
        use crate::precompiled::{Bundle, RECIPES};
        use crate::pso_manifest::{blob_path, encode_framed_payload, encode_recipe, PsoRecipe};
        use std::fs;
        let tmp = std::env::temp_dir().join(format!("dxil_index_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let root = tmp.join("ShaderCache");
        let pso = root.join(RECIPES);
        let bundle = Bundle {
            root: root.clone(),
            namespace: "ir4-test".into(),
            gpu_family: 1009,
            moltenvk: false,
            requests: 1,
            recipes: 1,
        };
        let key = 42u128;
        let file = root.join(format!("ir4-test/00/{key:032x}.aw2s"));
        let shader = encode_entry(&dummy_compiled(key, ShaderStage::Compute, b"MTLB_fixture"));
        write_atomic(&file, &shader).unwrap();
        fs::write(tmp.join("game.toml"), "game").unwrap();
        let rs_hash = hash128(b"root");
        let cs_hash = hash128(b"compute");
        write_atomic(&blob_path(&pso, rs_hash), b"root").unwrap();
        write_atomic(&blob_path(&pso, cs_hash), b"compute").unwrap();
        let recipe = PsoRecipe::Compute {
            rs_hash,
            cs_hash,
            pin_tg: false,
            immut_opt: true,
        };
        let records = encode_framed_payload(&encode_recipe(&recipe));
        fs::write(pso.join("records.p2m"), &records).unwrap();
        bundle.seal().unwrap();
        assert_eq!(Bundle::verify(&root).unwrap().namespace, bundle.namespace);
        // Exercise the native inventory across a chunk boundary. This fixture only
        // models the slice table, and is never supplied to a Metal device.
        let native = root.join(crate::precompiled::NATIVE_ARCHIVE);
        let mut container = vec![0u8; (1 << 20) + 3];
        let size = (container.len() - 28) as u32;
        container[..4].copy_from_slice(&0xcbfe_babeu32.to_be_bytes());
        container[4..8].copy_from_slice(&1u32.to_be_bytes());
        container[16..20].copy_from_slice(&28u32.to_be_bytes());
        container[20..24].copy_from_slice(&size.to_be_bytes());
        fs::write(&native, &container).unwrap();
        assert!(Bundle::verify(&root).is_err());
        assert!(bundle.seal().is_err());
        let utility = root.join(crate::precompiled::utility_library(false));
        fs::write(&utility, b"MTLB_fixture").unwrap();
        bundle.seal().unwrap();
        Bundle::verify(&root).unwrap();
        let second = root.join(crate::precompiled::archive_name(1));
        let third = root.join(crate::precompiled::archive_name(2));
        fs::write(&third, &container).unwrap();
        assert!(bundle.seal().is_err(), "archive parts must be consecutive");
        fs::write(&second, &container).unwrap();
        bundle.seal().unwrap();
        assert_eq!(Bundle::verify(&root).unwrap().native_archives().count(), 3);
        fs::remove_file(&third).unwrap();
        assert!(Bundle::verify(&root).is_err());
        fs::remove_file(&second).unwrap();
        bundle.seal().unwrap();
        *container.last_mut().unwrap() = 1;
        fs::write(&native, &container).unwrap();
        assert!(Bundle::verify(&root).is_err());
        fs::write(&native, &container[..container.len() - 1]).unwrap();
        assert!(bundle.seal().is_err());
        fs::remove_file(&native).unwrap();
        // Portable releases carry the same AIR library without a GPU slice.
        bundle.seal().unwrap();
        assert_eq!(
            Bundle::verify(&root).unwrap().utility_path().as_ref(),
            Some(&utility)
        );
        let other_mode = root.join(crate::precompiled::utility_library(true));
        fs::copy(&utility, &other_mode).unwrap();
        assert!(bundle.seal().is_err(), "ambiguous utility rounding mode");
        fs::remove_file(&other_mode).unwrap();
        fs::remove_file(&utility).unwrap();
        assert!(
            Bundle::verify(&root).is_err(),
            "declared library is missing"
        );
        bundle.seal().unwrap();
        assert!(Bundle::verify(&root).unwrap().utility_path().is_none());
        fs::write(tmp.join("game.toml"), "other").unwrap();
        assert!(Bundle::verify(&root).is_err());
        fs::write(tmp.join("game.toml"), "game").unwrap();
        for extra in [
            "other.aw2e",
            "device.mtl4a",
            "manifest/records.aw2m",
            "ir4-old/00/stale.aw2s",
        ] {
            write_atomic(&root.join(extra), b"stale").unwrap();
            assert!(Bundle::verify(&root).is_err(), "{extra}");
            fs::remove_file(root.join(extra)).unwrap();
        }
        fs::remove_file(&file).unwrap();
        assert!(Bundle::verify(&root).is_err());
        fs::write(&file, &shader[..shader.len() - 1]).unwrap();
        assert!(Bundle::verify(&root).is_err());
        fs::write(&file, &shader).unwrap();
        fs::write(pso.join("records.p2m"), [&records[..], &[1]].concat()).unwrap();
        assert!(Bundle::verify(&root).is_err());
        fs::write(pso.join("records.p2m"), records).unwrap();
        fs::remove_file(blob_path(&pso, cs_hash)).unwrap();
        assert!(Bundle::verify(&root).is_err());
        write_atomic(&blob_path(&pso, cs_hash), b"corrupt").unwrap();
        assert!(Bundle::verify(&root).is_err());
        fs::remove_dir_all(tmp).unwrap();
    }

    #[test]
    fn cache_only_hits_precompiled_and_rejects_misses_without_msc() {
        let tmp = std::env::temp_dir().join(format!("dxil_cache_only_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let ns = "ir4.0.1-uuid-cafebabe";
        std::fs::create_dir_all(tmp.join(ns)).unwrap();

        let cfg = CacheConfig { disk_dir: Some(tmp.clone()), memory_limit_bytes: 16 << 20 };
        let pipe = ShaderPipeline::with_policy(cfg, BackendKind::CacheOnly, CompilerPolicy::Msc).expect("cache-only open");
        assert_eq!(pipe.backend(), BackendKind::CacheOnly);
        assert_eq!(pipe.converter_fingerprint(), ns);

        // Seed one precompiled shader entry directly in the `.aw2s` cache format.
        let opts = CompileOptions::default();
        let fake_dxil = b"DXBC_TEST_PRECOMPILED_SHADER";
        let req = CompileRequest::new(fake_dxil, None, &opts).stage(ShaderStage::Fragment);
        let key = req.cache_key(pipe.converter_fingerprint());
        let seeded = dummy_compiled(key, ShaderStage::Fragment, b"MTLB_FAKE_AIR");
        let entry_path = pipe.cache().entry_path(key).unwrap();
        write_atomic(&entry_path, &encode_entry(&seeded)).unwrap();

        // Hit succeeds purely from disk with zero Metal Shader Converter dependency.
        let hit = pipe.compile(&req).expect("precompiled hit");
        assert_eq!(hit.stage, ShaderStage::Fragment);
        assert_eq!(hit.metallib, b"MTLB_FAKE_AIR");
        assert_eq!(pipe.stats().disk_hits, 1);

        // Miss fails honestly with Error::Load and does not persist a negative `.aw2e` file.
        let miss_req = CompileRequest::new(b"DXBC_MISSING", None, &opts).stage(ShaderStage::Vertex);
        let miss_key = miss_req.cache_key(pipe.converter_fingerprint());
        let err = pipe.compile(&miss_req).expect_err("miss must fail honestly");
        assert!(matches!(err, Error::Load(_)), "unexpected error variant: {err:?}");
        let msg = err.to_string();
        assert!(msg.contains("precompiled shader cache miss") && msg.contains(&format!("{miss_key:032x}")), "{msg}");
        assert!(!msg.contains("converter unavailable"), "{msg}");
        let fail_path = pipe.cache().entry_path(miss_key).unwrap().with_extension("aw2e");
        assert!(!fail_path.exists(), "cache-only miss must not poison disk failure cache");

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn cross_namespace_fallback_hits_and_rekeys_to_primary() {
        let root = std::env::temp_dir().join(format!("dxil_cross_ns_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let primary_root = root.join("primary");
        let fallback_root = root.join("fallback");
        let primary_ns = "ir4.0.1-60039344-1791220727";
        let fallback_ns = "ir4.0.1-uuid-deadbeef";
        std::fs::create_dir_all(primary_root.join(primary_ns)).unwrap();
        std::fs::create_dir_all(fallback_root.join(fallback_ns)).unwrap();

        let opts = CompileOptions::default();
        let fake_dxil = b"DXBC_CROSS_NS_SHADER";
        let req = CompileRequest::new(fake_dxil, None, &opts).stage(ShaderStage::Fragment);
        let fb_key = req.cache_key(fallback_ns);
        let primary_key = req.cache_key(primary_ns);
        assert_ne!(fb_key, primary_key);

        let seeded = dummy_compiled(fb_key, ShaderStage::Fragment, b"MTLB_FROM_BUNDLE");
        let fb_hex = format!("{fb_key:032x}");
        let fb_file = fallback_root
            .join(fallback_ns)
            .join(&fb_hex[..2])
            .join(format!("{fb_hex}.aw2s"));
        write_atomic(&fb_file, &encode_entry(&seeded)).unwrap();

        let prev_fb = std::env::var_os("PORT_SHADER_CACHE_FALLBACK");
        std::env::set_var("PORT_SHADER_CACHE_FALLBACK", &fallback_root);
        let cfg = CacheConfig { disk_dir: Some(primary_root.clone()), memory_limit_bytes: 16 << 20 };
        let pipe = ShaderPipeline::with_policy(cfg, BackendKind::CacheOnly, CompilerPolicy::Msc).expect("open pipeline");
        if let Some(v) = prev_fb {
            std::env::set_var("PORT_SHADER_CACHE_FALLBACK", v);
        } else {
            std::env::remove_var("PORT_SHADER_CACHE_FALLBACK");
        }

        assert_eq!(pipe.converter_fingerprint(), primary_ns);
        assert_eq!(pipe.cache().fallback_namespace(), Some(fallback_ns));

        // Cache-only lookup hits fallback under fallback_ns and re-keys into primary_ns.
        let hit = run_cache_only(|| pipe.compile(&req)).expect("cross-ns fallback hit");
        assert_eq!(hit.key, primary_key);
        assert_eq!(hit.metallib, b"MTLB_FROM_BUNDLE");
        assert_eq!(pipe.stats().disk_hits, 1);
        assert!(
            pipe.cache().entry_path(primary_key).unwrap().is_file(),
            "re-keyed entry should be persisted to primary cache"
        );

        // Strict run_cache_only rejects misses cleanly without compiling or writing `.aw2e`.
        let miss_req = CompileRequest::new(b"DXBC_UNCACHED", None, &opts).stage(ShaderStage::Vertex);
        let err = run_cache_only(|| pipe.compile(&miss_req)).expect_err("cache-only miss");
        assert!(matches!(err, Error::Load(_)));
        assert_eq!(pipe.stats().compiles, 0);

        // Cross-namespace fallback must ALSO resolve and re-key synthesized stage-in entries
        // alongside their vertex shaders (used by geometry and tessellation pipelines).
        let vs_dxil = b"DXBC_CROSS_NS_VS";
        let vs_req = CompileRequest::new(vs_dxil, None, &opts).stage(ShaderStage::Vertex);
        let vs_fb_key = vs_req.cache_key(fallback_ns);
        let vs_primary_key = vs_req.cache_key(primary_ns);
        let vs_hex = format!("{vs_fb_key:032x}");
        write_atomic(
            &fallback_root.join(fallback_ns).join(&vs_hex[..2]).join(format!("{vs_hex}.aw2s")),
            &encode_entry(&dummy_compiled(vs_fb_key, ShaderStage::Vertex, b"MTLB_VS_BUNDLE")),
        )
        .unwrap();

        let layout = vec![InputElement {
            semantic_name: "POSITION".to_string(),
            semantic_index: 0,
            format: 6,
            input_slot: 0,
            aligned_byte_offset: 0,
            input_slot_class: 0,
            instance_data_step_rate: 0,
        }];
        let si_fb_key = ShaderPipeline::stage_in_key(vs_fb_key, &layout, &opts, fallback_ns);
        let si_primary_key = ShaderPipeline::stage_in_key(vs_primary_key, &layout, &opts, primary_ns);
        assert_ne!(si_fb_key, si_primary_key);
        let si_hex = format!("{si_fb_key:032x}");
        write_atomic(
            &fallback_root.join(fallback_ns).join(&si_hex[..2]).join(format!("{si_hex}.aw2s")),
            &encode_entry(&dummy_compiled(si_fb_key, ShaderStage::Vertex, b"MTLB_SI_BUNDLE")),
        )
        .unwrap();

        let vs_hit = run_cache_only(|| pipe.compile(&vs_req)).expect("cross-ns VS fallback hit");
        assert_eq!(vs_hit.key, vs_primary_key);
        let si_hit =
            run_cache_only(|| pipe.stage_in(&vs_hit, &layout, &opts)).expect("cross-ns stage-in hit");
        assert_eq!(si_hit.key, si_primary_key);
        assert_eq!(si_hit.metallib, b"MTLB_SI_BUNDLE");
        assert!(
            pipe.cache().entry_path(si_primary_key).unwrap().is_file(),
            "re-keyed stage-in entry must be persisted to primary cache"
        );
        assert_eq!(pipe.stats().compiles, 0);

        // Re-open primary cache strictly disk-only with fallbacks disabled; both VS and stage-in
        // must hit from the re-keyed primary cache.
        let prev_fb2 = std::env::var_os("PORT_SHADER_CACHE_FALLBACK");
        std::env::set_var("PORT_SHADER_CACHE_FALLBACK", "0");
        let pipe2 = ShaderPipeline::with_policy(
            CacheConfig { disk_dir: Some(primary_root.clone()), memory_limit_bytes: 16 << 20 },
            BackendKind::CacheOnly,
            CompilerPolicy::Msc,
        )
        .expect("reopen primary-only pipeline");
        if let Some(v) = prev_fb2 {
            std::env::set_var("PORT_SHADER_CACHE_FALLBACK", v);
        } else {
            std::env::remove_var("PORT_SHADER_CACHE_FALLBACK");
        }
        let vs_hit2 = run_cache_only(|| pipe2.compile(&vs_req)).expect("primary VS hit");
        let si_hit2 =
            run_cache_only(|| pipe2.stage_in(&vs_hit2, &layout, &opts)).expect("primary stage-in hit");
        assert_eq!(si_hit2.key, si_primary_key);
        assert_eq!(si_hit2.metallib, b"MTLB_SI_BUNDLE");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn cache_only_miss_never_poisons_concurrent_normal_compile() {
        let root = std::env::temp_dir().join(format!("dxil_cache_only_iso_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let cache = Arc::new(ShaderCache::new(
            CacheConfig { disk_dir: Some(root.clone()), memory_limit_bytes: 16 << 20 },
            "ir4.0.1-uuid-iso",
        ));

        // Plant a corrupt disk entry for `key` to simulate warm launch with a corrupt Tier-1 file.
        let key: u128 = 0xfeed_face_cafe_babe_0123_4567_89ab_cdef;
        let corrupt_path = cache.entry_path(key).unwrap();
        write_atomic(&corrupt_path, b"CORRUPT").unwrap();

        let barrier = Arc::new(std::sync::Barrier::new(2));
        let c1 = cache.clone();
        let b1 = barrier.clone();
        let h_hydrate = std::thread::spawn(move || {
            b1.wait();
            run_cache_only(|| {
                c1.get_or_compile(key, || panic!("cache-only must never run compile closure"))
            })
        });
        let c2 = cache.clone();
        let b2 = barrier.clone();
        let h_normal = std::thread::spawn(move || {
            b2.wait();
            c2.get_or_compile(key, || Ok(dummy_compiled(key, ShaderStage::Compute, b"MTLB_OK")))
        });

        let hydrate_res = h_hydrate.join().unwrap();
        let normal_res = h_normal.join().unwrap();
        assert!(
            normal_res.is_ok(),
            "normal compile must succeed even when racing with cache-only miss: {normal_res:?}"
        );
        assert_eq!(normal_res.unwrap().metallib, b"MTLB_OK");
        // Hydration either hit after normal compiled or missed cleanly without poisoning normal.
        if let Ok(s) = hydrate_res {
            assert_eq!(s.metallib, b"MTLB_OK");
        }
        assert!(cache.inflight.lock().unwrap().is_empty());
        assert!(cache.failed.lock().unwrap().is_empty());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn port_shader_cache_fallback_zero_disables_all_fallback_roots() {
        let root = std::env::temp_dir().join(format!("dxil_fb_disable_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let primary_root = root.join("primary");
        let fake_home = root.join("home");
        let home_fb = fake_home.join("Library/Caches/port-factory/shaders");
        let ns = "ir4.0.1-uuid-0123456789abcdef0123456789abcdef";
        std::fs::create_dir_all(primary_root.join(ns)).unwrap();

        let opts = CompileOptions::default();
        let req = CompileRequest::new(b"DXBC_ONLY_IN_HOME_FB", None, &opts).stage(ShaderStage::Compute);
        let key = req.cache_key(ns);
        let hex = format!("{key:032x}");
        let fb_file = home_fb.join(ns).join(&hex[..2]).join(format!("{hex}.aw2s"));
        write_atomic(&fb_file, &encode_entry(&dummy_compiled(key, ShaderStage::Compute, b"MTLB_HOME"))).unwrap();

        let prev_fb = std::env::var_os("PORT_SHADER_CACHE_FALLBACK");
        let prev_home = std::env::var_os("HOME");
        std::env::set_var("HOME", &fake_home);
        for disable_val in ["0", "off", "none"] {
            std::env::set_var("PORT_SHADER_CACHE_FALLBACK", disable_val);
            assert!(
                fallback_cache_roots().is_empty(),
                "PORT_SHADER_CACHE_FALLBACK={disable_val} must disable all fallback roots"
            );
        }
        std::env::set_var("PORT_SHADER_CACHE_FALLBACK", "0");
        let cfg = CacheConfig { disk_dir: Some(primary_root.clone()), memory_limit_bytes: 16 << 20 };
        let pipe = ShaderPipeline::with_policy(cfg, BackendKind::CacheOnly, CompilerPolicy::Msc).expect("open pipeline");
        if let Some(v) = prev_fb {
            std::env::set_var("PORT_SHADER_CACHE_FALLBACK", v);
        } else {
            std::env::remove_var("PORT_SHADER_CACHE_FALLBACK");
        }
        if let Some(v) = prev_home {
            std::env::set_var("HOME", v);
        } else {
            std::env::remove_var("HOME");
        }

        assert!(pipe.cache().fallback_namespace().is_none());
        let err = run_cache_only(|| pipe.compile(&req)).expect_err("must not fall back to HOME cache");
        assert!(matches!(err, Error::Load(_)));

        let _ = std::fs::remove_dir_all(&root);
    }
}
