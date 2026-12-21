//! Shared PSO recipe manifest writer (`records.p2m` + `blobs/`), directory
//! discovery, per-game manifest scoping, prewarmed-ledger helpers, and the
//! backend-neutral hook registry for portable graphics APIs (`sm13-metal`,
//! `opengl-metal`, `vulkan-metal`).

use dxil_metal::hash::hash128;
use dxil_metal::pso_cache::{PipelineCache, PipelineCacheConfig};
pub use dxil_metal::pso_manifest::RECORDS_FILE;
use dxil_metal::pso_manifest::{
    blob_path, compute_entries_digest, compute_keys_digest, encode_framed_payload, encode_recipe,
    manifest_dir_digest, parse_records, write_atomic_once, OpenGlRecipe, PortablePsoManifest,
    PsoRecipe, Sm13Recipe, VulkanRecipe,
};
use dxil_metal::{CompiledShader, ShaderPipeline};
use std::collections::HashSet;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};

/// Key namespace and value for one expected device pipeline.
/// Equality includes the namespace, even when both hashes are identical.
#[derive(Debug, Clone, Copy, Hash, Eq, PartialEq)]
pub enum ExpectedCacheKey {
    Compute(u128),
    Render(u128),
}

// ---------------------------------------------------------------------------
// Portable backend hook registry (SM1–3, OpenGL, Vulkan)
// ---------------------------------------------------------------------------

/// Callbacks registered by `sm13-metal` so `PsoRecipe::Sm13` and `ManifestKind::Sm13`
/// participate in unified prewarming without depending on `d3d12-metal`.
#[derive(Clone, Copy)]
pub struct Sm13Hooks {
    pub expected_key: fn(
        &Sm13Recipe,
        u128,
        &dyn Fn(u128) -> Result<Vec<u8>, String>,
    ) -> Result<u128, String>,
    pub replay: fn(
        &PipelineCache,
        &Sm13Recipe,
        u128,
        &dyn Fn(u128) -> Result<Vec<u8>, String>,
    ) -> Result<(), String>,
    pub replay_stage: fn(&CompiledShader) -> Result<(), String>,
}

/// Callbacks registered by `opengl-metal` so `PsoRecipe::OpenGl` participates in
/// unified prewarming without depending on `d3d12-metal`.
#[derive(Clone, Copy)]
pub struct OpenGlHooks {
    pub pipeline_key: fn(&[&CompiledShader]) -> u128,
    pub replay: fn(&PipelineCache, &OpenGlRecipe, &[&CompiledShader]) -> Result<(), String>,
}

/// Callbacks registered by `vulkan-metal` so `PsoRecipe::Vulkan` participates in
/// unified prewarming without depending on `d3d12-metal`.
#[derive(Clone, Copy)]
pub struct VulkanHooks {
    pub expected_key:
        fn(&VulkanRecipe, &[&CompiledShader]) -> Result<Vec<ExpectedCacheKey>, String>,
    pub replay: fn(&PipelineCache, &VulkanRecipe, &[&CompiledShader]) -> Result<(), String>,
}

static SM13_HOOKS: OnceLock<Sm13Hooks> = OnceLock::new();
static OPENGL_HOOKS: OnceLock<OpenGlHooks> = OnceLock::new();
static VULKAN_HOOKS: OnceLock<VulkanHooks> = OnceLock::new();

pub fn register_sm13_hooks(hooks: Sm13Hooks) {
    let _ = SM13_HOOKS.set(hooks);
}

pub fn sm13_hooks() -> Result<Sm13Hooks, String> {
    SM13_HOOKS
        .get()
        .copied()
        .ok_or_else(|| "sm13-metal PSO hooks are not registered".to_string())
}

pub fn register_opengl_hooks(hooks: OpenGlHooks) {
    let _ = OPENGL_HOOKS.set(hooks);
}

pub fn opengl_hooks() -> Result<OpenGlHooks, String> {
    OPENGL_HOOKS
        .get()
        .copied()
        .ok_or_else(|| "opengl-metal PSO hooks are not registered".to_string())
}

pub fn register_vulkan_hooks(hooks: VulkanHooks) {
    let _ = VULKAN_HOOKS.set(hooks);
}

pub fn vulkan_hooks() -> Result<VulkanHooks, String> {
    VULKAN_HOOKS
        .get()
        .copied()
        .ok_or_else(|| "vulkan-metal PSO hooks are not registered".to_string())
}

// ---------------------------------------------------------------------------
// Manifest discovery & per-game scoping
// ---------------------------------------------------------------------------

pub static AUTO_SCOPED_PSO_MANIFEST: AtomicBool = AtomicBool::new(false);
pub static AUTO_SCOPED_SHADER_MANIFEST: AtomicBool = AtomicBool::new(false);

pub fn scope_default_manifests_for_app_id(app_id: &str) {
    let trimmed = app_id.trim();
    if trimmed.is_empty() {
        return;
    }
    if std::env::var_os("PORT_PSO_MANIFEST").is_none()
        && std::env::var_os("AW2_PSO_MANIFEST").is_none()
    {
        if let Some(pso_root) = PipelineCacheConfig::from_env().dir {
            let per_game = dxil_metal::pso_manifest::per_game_manifest_dir(&pso_root, trimmed);
            std::env::set_var("PORT_PSO_MANIFEST", &per_game);
            std::env::set_var("AW2_PSO_MANIFEST", &per_game);
            AUTO_SCOPED_PSO_MANIFEST.store(true, Ordering::Relaxed);
        }
    } else {
        AUTO_SCOPED_PSO_MANIFEST.store(false, Ordering::Relaxed);
    }
    if std::env::var_os("PORT_SHADER_MANIFEST").is_none()
        && std::env::var_os("AW2_SHADER_MANIFEST").is_none()
    {
        if let Some(shader_root) = dxil_metal::CacheConfig::from_env().disk_dir {
            let per_game =
                dxil_metal::pso_manifest::per_game_shader_manifest_dir(&shader_root, trimmed);
            std::env::set_var("PORT_SHADER_MANIFEST", &per_game);
            std::env::set_var("AW2_SHADER_MANIFEST", &per_game);
            AUTO_SCOPED_SHADER_MANIFEST.store(true, Ordering::Relaxed);
        }
    } else {
        AUTO_SCOPED_SHADER_MANIFEST.store(false, Ordering::Relaxed);
    }
}

/// Discovers read-only bundled/fallback PSO manifest directories.
pub fn discover_fallback_dirs() -> Vec<PathBuf> {
    if let Some(bundle) = dxil_metal::precompiled::active() {
        return (bundle.recipes != 0)
            .then(|| bundle.root.join(dxil_metal::precompiled::RECIPES))
            .into_iter()
            .collect();
    }
    let mut out = Vec::new();
    let mut push_if_valid = |d: PathBuf| {
        if d.join(RECORDS_FILE).is_file() && !out.contains(&d) {
            out.push(d);
        }
    };
    if let Some(v) = std::env::var_os("PORT_PSO_MANIFEST_FALLBACK").filter(|v| !v.is_empty()) {
        push_if_valid(PathBuf::from(v));
    }
    if let Some(v) = std::env::var_os("PORT_SHADER_CACHE_FALLBACK").filter(|v| !v.is_empty()) {
        let disabled = v.to_str().is_some_and(|s| {
            let t = s.trim();
            t == "0" || t.eq_ignore_ascii_case("off") || t.eq_ignore_ascii_case("none")
        });
        if disabled {
            return out;
        }
        push_if_valid(PathBuf::from(v).join("pso/pso_manifest"));
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            push_if_valid(parent.join("ShaderCache/pso/pso_manifest"));
            push_if_valid(parent.join("../Resources/ShaderCache/pso/pso_manifest"));
        }
    }
    out
}

/// Discovers existing PSO manifest directories in priority order.
pub fn discover_dirs() -> Vec<PathBuf> {
    if dxil_metal::precompiled::active().is_some() {
        return discover_fallback_dirs();
    }
    let mut out = Vec::new();
    let mut push_if_valid = |d: PathBuf| {
        if d.join(RECORDS_FILE).is_file() && !out.contains(&d) {
            out.push(d);
        }
    };
    match std::env::var_os("PORT_PSO_MANIFEST").or_else(|| std::env::var_os("AW2_PSO_MANIFEST")) {
        Some(v) if v.is_empty() || v == "0" || v.eq_ignore_ascii_case("off") => {
            return out;
        }
        Some(v) => push_if_valid(PathBuf::from(v)),
        None => {
            if let Some(d) = PipelineCacheConfig::from_env().dir {
                push_if_valid(d.join("pso_manifest"));
                if let Ok(rd) = std::fs::read_dir(d.join("pso_manifests")) {
                    let mut subs: Vec<PathBuf> = rd
                        .flatten()
                        .map(|e| e.path())
                        .filter(|p| p.is_dir())
                        .collect();
                    subs.sort();
                    for sub in subs {
                        push_if_valid(sub);
                    }
                }
            }
        }
    }
    for fb in discover_fallback_dirs() {
        push_if_valid(fb);
    }
    out
}

/// Discovers PSO manifest directories eligible for automatic warm-launch selective repair.
pub fn discover_warm_launch_pso_dirs() -> Vec<PathBuf> {
    if dxil_metal::precompiled::active().is_some() {
        return discover_dirs();
    }
    let mut out = Vec::new();
    let mut push_if_valid = |d: PathBuf| {
        if d.join(RECORDS_FILE).is_file() && !out.contains(&d) {
            out.push(d);
        }
    };
    match std::env::var_os("PORT_PSO_MANIFEST").or_else(|| std::env::var_os("AW2_PSO_MANIFEST")) {
        Some(v) if v.is_empty() || v == "0" || v.eq_ignore_ascii_case("off") => {
            return out;
        }
        Some(v) => push_if_valid(PathBuf::from(v)),
        None => {
            if let Some(d) = PipelineCacheConfig::from_env().dir {
                push_if_valid(d.join("pso_manifest"));
            }
        }
    }
    for fb in discover_fallback_dirs() {
        push_if_valid(fb);
    }
    out
}

// ---------------------------------------------------------------------------
// Prewarmed ledger helpers
// ---------------------------------------------------------------------------

pub fn ledger_key(digest: u128, namespace: &str) -> u128 {
    if digest == 0 || dxil_metal::CompilerPolicy::from_namespace(namespace).is_none() {
        return digest;
    }
    let mut h = dxil_metal::hash::KeyHasher::new("port-factory/prewarmed/v2");
    h.bytes(namespace.as_bytes()).u128(digest);
    h.finish()
}

pub fn active_ledger_key(digest: u128) -> Result<u128, dxil_metal::Error> {
    let namespace = match dxil_metal::precompiled::active() {
        Some(bundle) => bundle.namespace.as_str(),
        None if dxil_metal::CompilerPolicy::from_env()? == dxil_metal::CompilerPolicy::Msc
            && std::env::var_os("PORT_SHADER_FINGERPRINT").is_none()
            && std::env::var_os("AW2_SHADER_FINGERPRINT").is_none() =>
        {
            return Ok(digest);
        }
        None => ShaderPipeline::global()?.converter_fingerprint(),
    };
    Ok(ledger_key(digest, namespace))
}

pub fn is_prewarmed(cache: &PipelineCache, digest: u128) -> bool {
    active_ledger_key(digest).is_ok_and(|key| cache.is_manifest_prewarmed(key))
}

pub fn mark_prewarmed(cache: &PipelineCache, digest: u128) -> Result<(), dxil_metal::Error> {
    cache.mark_manifest_prewarmed(active_ledger_key(digest)?)
}

// ---------------------------------------------------------------------------
// Shared append-only recipe writer
// ---------------------------------------------------------------------------

/// Append-only, deduplicated writer for GPU/OS-independent PSO recipes shared
/// across D3D12, Vulkan, OpenGL, and SM 1–3.
pub struct RecipeWriter {
    dir: PathBuf,
    fallback_dirs: Vec<PathBuf>,
    file: Mutex<File>,
    seen: RwLock<HashSet<u128>>,
    initial_own_digest: u128,
    own_keys: Mutex<HashSet<u128>>,
    appended_in_session: AtomicUsize,
    recorded_with_nonzero_tbuf: AtomicBool,
    stored_blobs: Mutex<HashSet<u128>>,
}

impl RecipeWriter {
    pub fn open(dir: impl Into<PathBuf>) -> Result<Self, String> {
        Self::open_with_fallbacks(dir, Vec::new())
    }

    pub fn open_with_fallbacks(
        dir: impl Into<PathBuf>,
        fallback_dirs: Vec<PathBuf>,
    ) -> Result<Self, String> {
        let dir = dir.into();
        std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let path = dir.join(RECORDS_FILE);
        let existing = match std::fs::read(&path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(format!("{}: {e}", path.display())),
        };
        let (entries, clean) = parse_records(&existing);
        if !clean {
            log::warn!(
                target: "metal",
                "pso manifest {}: ignoring torn tail after {} record(s)",
                path.display(),
                entries.len()
            );
        }
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        let mut seen = HashSet::with_capacity(entries.len());
        let mut own_keys = HashSet::with_capacity(entries.len());
        let mut stored_blobs = HashSet::new();
        for e in &entries {
            seen.insert(e.key);
            own_keys.insert(e.key);
            e.recipe.visit_blob_hashes(|h| {
                stored_blobs.insert(h);
            });
        }
        let initial_own_digest = compute_entries_digest(&entries);
        let mut active_fallbacks = Vec::new();
        for fb in fallback_dirs {
            if fb == dir {
                continue;
            }
            if let Ok(m) = PortablePsoManifest::load(&fb) {
                seen.reserve(m.entries.len());
                for e in &m.entries {
                    seen.insert(e.key);
                }
                active_fallbacks.push(fb);
            }
        }
        Ok(Self {
            dir,
            fallback_dirs: active_fallbacks,
            file: Mutex::new(file),
            seen: RwLock::new(seen),
            initial_own_digest,
            own_keys: Mutex::new(own_keys),
            appended_in_session: AtomicUsize::new(0),
            recorded_with_nonzero_tbuf: AtomicBool::new(false),
            stored_blobs: Mutex::new(stored_blobs),
        })
    }

    pub fn from_env() -> Option<Self> {
        if dxil_metal::precompiled::active().is_some() {
            return None;
        }
        let dir = match std::env::var_os("PORT_PSO_MANIFEST")
            .or_else(|| std::env::var_os("AW2_PSO_MANIFEST"))
        {
            Some(v) if v.is_empty() || v == "0" || v == "off" => return None,
            Some(v) => PathBuf::from(v),
            None => PipelineCacheConfig::from_env().dir?.join("pso_manifest"),
        };
        match Self::open_with_fallbacks(&dir, discover_fallback_dirs()) {
            Ok(w) => Some(w),
            Err(e) => {
                log::warn!(target: "metal", "pso manifest disabled: {e}");
                None
            }
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn len(&self) -> usize {
        self.seen.read().unwrap().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn has_seen(&self, key: u128) -> bool {
        self.seen.read().unwrap().contains(&key)
    }

    pub fn has_stored_blob(&self, h: u128) -> bool {
        self.stored_blobs.lock().unwrap().contains(&h)
    }

    pub fn ensure_blob_with_hash(&self, h: u128, bytes: &[u8]) -> Result<(), String> {
        if self.stored_blobs.lock().unwrap().contains(&h) {
            return Ok(());
        }
        write_atomic_once(&blob_path(&self.dir, h), bytes)?;
        self.stored_blobs.lock().unwrap().insert(h);
        Ok(())
    }

    pub fn ensure_blob_from_fallbacks(&self, h: u128) -> Result<(), String> {
        if self.stored_blobs.lock().unwrap().contains(&h) {
            return Ok(());
        }
        let dst = blob_path(&self.dir, h);
        if dst.is_file() {
            self.stored_blobs.lock().unwrap().insert(h);
            return Ok(());
        }
        for fb in &self.fallback_dirs {
            let src = blob_path(fb, h);
            if let Ok(bytes) = std::fs::read(&src) {
                if hash128(&bytes) == h {
                    write_atomic_once(&dst, &bytes)?;
                    self.stored_blobs.lock().unwrap().insert(h);
                    return Ok(());
                }
            }
        }
        Err(format!(
            "missing blob {:032x} in {} and fallback manifests",
            h,
            self.dir.display()
        ))
    }

    /// Append a pre-encoded recipe payload if `key` has not yet been seen.
    /// Set `taint_ledger` when D3D12 software typed-buffer masks are non-zero so
    /// the clean-exit fast path does not advance `prewarmed_manifests.txt`.
    pub fn append_encoded_record(
        &self,
        key: u128,
        payload: &[u8],
        taint_ledger: bool,
    ) -> Result<bool, String> {
        let rec = encode_framed_payload(payload);
        let mut seen = self.seen.write().unwrap();
        if !seen.insert(key) {
            return Ok(false);
        }
        self.file
            .lock()
            .unwrap()
            .write_all(&rec)
            .map_err(|e| format!("{}: {e}", self.dir.join(RECORDS_FILE).display()))?;
        if taint_ledger {
            self.recorded_with_nonzero_tbuf
                .store(true, Ordering::Release);
        }
        self.own_keys.lock().unwrap().insert(key);
        self.appended_in_session.fetch_add(1, Ordering::AcqRel);
        Ok(true)
    }

    pub fn record_sm13(
        &self,
        key: u128,
        payload: &[u8],
        stages: [(u128, &[u8]); 2],
    ) -> Result<bool, String> {
        if self.has_seen(key) {
            return Ok(false);
        }
        for (hash, bytes) in stages {
            self.ensure_blob_with_hash(hash, bytes)?;
        }
        self.append_encoded_record(key, payload, false)
    }

    pub fn record_opengl(&self, stages: &[(&CompiledShader, &str)]) -> Result<bool, String> {
        let state = OpenGlRecipe::from_compiled(stages)?;
        let payload = encode_recipe(&PsoRecipe::OpenGl {
            state: Box::new(state),
        });
        let key = hash128(&payload);
        if self.has_seen(key) {
            return Ok(false);
        }
        for (_, source) in stages {
            let bytes = source.as_bytes();
            self.ensure_blob_with_hash(hash128(bytes), bytes)?;
        }
        self.append_encoded_record(key, &payload, false)
    }

    pub fn record_vulkan(
        &self,
        state: &VulkanRecipe,
        blobs: &[(u128, &[u8])],
    ) -> Result<bool, String> {
        let payload = encode_recipe(&PsoRecipe::Vulkan {
            state: Box::new(state.clone()),
        });
        let key = hash128(&payload);
        if self.has_seen(key) {
            return Ok(false);
        }
        for &(hash, bytes) in blobs {
            self.ensure_blob_with_hash(hash, bytes)?;
        }
        self.append_encoded_record(key, &payload, false)
    }
}

static GLOBAL_WRITER: OnceLock<Option<Arc<RecipeWriter>>> = OnceLock::new();

/// Shared `Arc` backing [`global_writer`], allowing `d3d12-metal` to attach its
/// D3D12-specific root-signature and lazy-ICB caches around the exact same writer.
pub fn global_writer_arc() -> Option<&'static Arc<RecipeWriter>> {
    GLOBAL_WRITER
        .get_or_init(|| RecipeWriter::from_env().map(Arc::new))
        .as_ref()
}

/// Process-wide PSO manifest writer (returns `None` when disabled or unwritable).
pub fn global_writer() -> Option<&'static RecipeWriter> {
    global_writer_arc().map(Arc::as_ref)
}

/// Called after a clean final [`PipelineCache::flush`] at process exit to advance
/// `prewarmed_manifests.txt` when safe.
pub fn note_session_flushed(cache: &PipelineCache) {
    let Some(Some(w)) = GLOBAL_WRITER.get() else {
        return;
    };
    if w.appended_in_session.load(Ordering::Acquire) == 0
        || w.recorded_with_nonzero_tbuf.load(Ordering::Acquire)
    {
        return;
    }
    if w.initial_own_digest != 0 && !is_prewarmed(cache, w.initial_own_digest) {
        return;
    }
    let expected_digest = {
        let keys = w.own_keys.lock().unwrap();
        compute_keys_digest(keys.iter().copied())
    };
    if expected_digest == 0 || is_prewarmed(cache, expected_digest) {
        return;
    }
    if manifest_dir_digest(w.dir()).ok() == Some(expected_digest) {
        if let Err(e) = mark_prewarmed(cache, expected_digest) {
            log::warn!(
                target: "metal",
                "pso manifest: advance prewarmed ledger on exit failed: {e}"
            );
        }
    }
}
