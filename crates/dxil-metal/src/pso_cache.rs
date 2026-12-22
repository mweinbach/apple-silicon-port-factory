//! PSO-level cache on the Metal 4 pipeline archive machinery (feature `metal`).
//!
//! Converting DXIL to a metallib is cached by [`crate::ShaderPipeline`]. Turning that into a
//! pipeline state means compiling AIR to GPU machine code, which this module caches across runs:
//!
//! * The cache owns the [`MTL4Compiler`]. When a disk directory is configured, the compiler gets
//!   an [`MTL4PipelineDataSetSerializer`] (capture binaries), so every pipeline it builds can be
//!   written out as an [`MTL4Archive`].
//! * On open, every `*.mtl4a` archive in `<dir>/<device+OS id>/` is loaded. A pipeline request
//!   first asks each archive (`newXPipelineStateWithDescriptor:error:`). That is a hit with no
//!   compilation. Only on a miss does the compiler build it, and the serializer captures it.
//! * [`PipelineCache::flush`] writes the session's misses as one new archive. Nothing is
//!   written if there were no misses. When more than `max_archives` non-deferred indexed archives
//!   exist at open, the session runs in compaction mode: lookups go through the compiler with all
//!   archives as `lookupArchives`, which is fast since the binaries come from the archives, and
//!   the serializer captures every pipeline used. Flush durably publishes and verifies the
//!   replacement archive + `.idx` sidecar. Deletion requires a complete, nonempty index
//!   and replacement coverage for every key. Older indexes can still accelerate lookups,
//!   but cannot prove that the archive contains no unkeyed pipelines.
//! * Optional in-memory deduplication: pass a key (e.g. a hash of the shader cache keys plus
//!   the fixed-function state) and repeated requests return the same pipeline object.
//!
//! Archives are only valid for one GPU and OS build. The directory name hashes
//! `MTLDevice.name` and the OS version string, so an OS update starts a fresh set.
//!
//! ```no_run
//! # use objc2_metal::*;
//! # fn demo(device: &objc2::runtime::ProtocolObject<dyn MTLDevice>, desc: &MTL4ComputePipelineDescriptor) -> Result<(), dxil_metal::Error> {
//! use dxil_metal::pso_cache::PipelineCache;
//! let cache = PipelineCache::from_env(device)?;   // AW2_PSO_CACHE, default <shader cache>/pso
//! let compiler = cache.compiler();                 // use it for MTL4 libraries etc. too
//! let pso = cache.compute_pipeline(Some(0x1234), desc)?;
//! cache.flush()?;                                  // at shutdown / after loading screens
//! # let _ = (compiler, pso); Ok(()) }
//! ```

use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, ProtocolObject};
use objc2_foundation::{NSArray, NSError, NSProcessInfo, NSString, NSURL};
use objc2_metal::{
    MTL4Archive, MTL4Compiler, MTL4CompilerDescriptor, MTL4CompilerTaskOptions, MTL4ComputePipelineDescriptor,
    MTL4LibraryDescriptor, MTL4LibraryFunctionDescriptor, MTL4PipelineDataSetSerializer,
    MTL4PipelineDataSetSerializerConfiguration, MTL4PipelineDataSetSerializerDescriptor, MTL4PipelineDescriptor,
    MTLCompileOptions, MTLComputePipelineState, MTLDevice, MTLLanguageVersion, MTLLibrary,
    MTLMathFloatingPointFunctions, MTLMathMode, MTLRenderPipelineState, MTLShaderValidation,
};

use crate::Error;

#[cfg(target_os = "macos")]
mod inspection;
#[cfg(target_os = "macos")]
pub use inspection::DevicePipelineIndex;

/// `MTLLanguageVersion4_1` (`(4 << 16) + 1`, introduced in macOS 27 / Metal 4.1).
pub const LANGUAGE_VERSION_4_1: MTLLanguageVersion = MTLLanguageVersion((4 << 16) + 1);

/// `MTLFloatingPointConversionRoundingModeTowardZero` (macOS 27 / iOS 27, Metal 4.1 §1.6.3).
const FP_CONVERSION_ROUNDING_RTZ: isize = 1;

/// Options for compiling MSL source via [`PipelineCache::library_from_source_with_compile_opts`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SourceCompileOptions {
    /// Force `MTLMathMode::Fast` and `MTLMathFloatingPointFunctions::Fast`.
    pub fast_math: bool,
    /// Metal 4.1 (`macOS 27` / `iOS 27`): request round-toward-zero narrowing float conversions
    /// (`MTLFloatingPointConversionRoundingModeTowardZero` / `-fmetal-rtz-fp-conversion`) for
    /// DirectX/SPIR-V compatibility (`half(70000.0f) == 65504.0` instead of `+Inf`).
    /// Ignored gracefully on older OSes via `respondsToSelector:`.
    pub rtz_fp_conversion: bool,
}

/// True when `PORT_METAL41_RTZ_FP` (or master `PORT_METAL41`) opts into MSL 4.1 RTZ float
/// conversion rounding mode, or when a `compat` shader profile is active and the runtime
/// device probe confirmed RTZ support (and neither env knob explicitly disabled it).
/// Default `false` under `Profile::Strict`.
pub fn rtz_fp_conversion_enabled() -> bool {
    if let Some(v) = crate::native::env_rtz_fp_conversion() {
        return v;
    }
    crate::native_dxil::Profile::from_env().is_ok_and(|p| p.is_compat())
        && crate::native::probed_rtz_fp_conversion() == Some(true)
}

pub type ComputePipeline = Retained<ProtocolObject<dyn MTLComputePipelineState>>;
pub type RenderPipeline = Retained<ProtocolObject<dyn MTLRenderPipelineState>>;
pub type Library = Retained<ProtocolObject<dyn MTLLibrary>>;

/// Archives beyond which a session compacts (override: `PORT_PSO_MAX_ARCHIVES` / `AW2_PSO_MAX_ARCHIVES`).
/// High on iOS (256) so read-only `.mtl4a` archives are never forced back through `MTL4Compiler`
/// + serializer during gameplay (compacting burns hundreds of MiB of LLVM compiler scratch).
#[cfg(target_os = "ios")]
pub const DEFAULT_MAX_ARCHIVES: usize = 256;
#[cfg(not(target_os = "ios"))]
pub const DEFAULT_MAX_ARCHIVES: usize = 64;
const ARCHIVE_EXT: &str = "mtl4a";
const IDX_EXT: &str = "idx";
const TMP_PREFIX: &str = "tmp-";
const IDX_MAGIC: [u8; 4] = *b"M4IX";
const IDX_VERSION: u32 = 2;
const KIND_COMPUTE: u8 = 1;
const KIND_RENDER: u8 = 2;
const PREWARMED_MANIFESTS_FILE: &str = "prewarmed_manifests.txt";
const COMPACTION_STATE_FILE: &str = "compaction_state.txt";
const DIR_LOCK_FILE: &str = ".pso_cache.lock";

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);
static ACTIVE_TMP_FILES: OnceLock<Mutex<HashSet<PathBuf>>> = OnceLock::new();

fn active_tmp_files() -> &'static Mutex<HashSet<PathBuf>> {
    ACTIVE_TMP_FILES.get_or_init(|| Mutex::new(HashSet::new()))
}

fn tmp_name_for(base_name: &str) -> String {
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("{TMP_PREFIX}p{}-{seq}-{base_name}", std::process::id())
}

fn parse_tmp_pid(file_name: &str) -> Option<u32> {
    let rest = file_name.strip_prefix("tmp-p")?;
    let pid_str = rest.split('-').next()?;
    pid_str.parse::<u32>().ok()
}

/// RAII guard for a staged `tmp-*` file: keeps it registered in `ACTIVE_TMP_FILES` so sibling
/// `PipelineCache::open` calls in the same process never delete it, and unlinks it on drop if
/// publication did not disarm the guard.
struct ActiveTmpFile {
    path: PathBuf,
    unlink_on_drop: bool,
}

impl ActiveTmpFile {
    fn new(path: PathBuf) -> Self {
        active_tmp_files().lock().unwrap().insert(path.clone());
        Self { path, unlink_on_drop: true }
    }

    fn path(&self) -> &Path {
        &self.path
    }

    fn disarm(mut self) {
        self.unlink_on_drop = false;
        active_tmp_files().lock().unwrap().remove(&self.path);
    }
}

impl Drop for ActiveTmpFile {
    fn drop(&mut self) {
        if self.unlink_on_drop {
            let _ = std::fs::remove_file(&self.path);
        }
        active_tmp_files().lock().unwrap().remove(&self.path);
    }
}

#[cfg(unix)]
mod fs_sync {
    use std::ffi::c_int;
    use std::fs::{File, OpenOptions};
    use std::os::unix::io::AsRawFd;
    use std::path::Path;

    use super::DIR_LOCK_FILE;
    use crate::Error;

    const LOCK_SH: c_int = 1;
    const LOCK_EX: c_int = 2;
    const LOCK_NB: c_int = 4;
    const LOCK_UN: c_int = 8;

    #[cfg(target_vendor = "apple")]
    const ERRNO_ESRCH: i32 = 3;
    #[cfg(not(target_vendor = "apple"))]
    const ERRNO_ESRCH: i32 = 3;

    extern "C" {
        fn flock(fd: c_int, operation: c_int) -> c_int;
        fn kill(pid: i32, sig: c_int) -> c_int;
    }

    pub struct DirLockGuard {
        file: File,
    }

    impl Drop for DirLockGuard {
        fn drop(&mut self) {
            unsafe {
                flock(self.file.as_raw_fd(), LOCK_UN);
            }
        }
    }

    fn flock_retry(file: &File, op: c_int) -> std::io::Result<()> {
        loop {
            let rc = unsafe { flock(file.as_raw_fd(), op) };
            if rc == 0 {
                return Ok(());
            }
            let err = std::io::Error::last_os_error();
            if err.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return Err(err);
        }
    }

    fn open_lock_file(dir: &Path) -> Result<File, Error> {
        let p = dir.join(DIR_LOCK_FILE);
        OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .open(&p)
            .map_err(|e| Error::Io(format!("pso cache: open lock {}: {e}", p.display())))
    }

    pub fn lock_shared(dir: &Path) -> Result<DirLockGuard, Error> {
        let file = open_lock_file(dir)?;
        flock_retry(&file, LOCK_SH)
            .map_err(|e| Error::Io(format!("pso cache: flock(LOCK_SH) {}: {e}", dir.display())))?;
        Ok(DirLockGuard { file })
    }

    pub fn lock_shared_if_present(dir: &Path) -> Option<DirLockGuard> {
        let file = File::open(dir.join(DIR_LOCK_FILE)).ok()?;
        flock_retry(&file, LOCK_SH).ok()?;
        Some(DirLockGuard { file })
    }

    pub fn lock_exclusive(dir: &Path) -> Result<DirLockGuard, Error> {
        let file = open_lock_file(dir)?;
        flock_retry(&file, LOCK_EX)
            .map_err(|e| Error::Io(format!("pso cache: flock(LOCK_EX) {}: {e}", dir.display())))?;
        Ok(DirLockGuard { file })
    }

    pub fn try_lock_exclusive(dir: &Path) -> Option<DirLockGuard> {
        let file = open_lock_file(dir).ok()?;
        flock_retry(&file, LOCK_EX | LOCK_NB).ok()?;
        Some(DirLockGuard { file })
    }

    pub fn sync_file(path: &Path) -> Result<(), Error> {
        let f = File::open(path)
            .map_err(|e| Error::Io(format!("pso cache: open for sync {}: {e}", path.display())))?;
        f.sync_all()
            .map_err(|e| Error::Io(format!("pso cache: fsync {}: {e}", path.display())))
    }

    pub fn sync_dir(dir: &Path) -> Result<(), Error> {
        let f = File::open(dir)
            .map_err(|e| Error::Io(format!("pso cache: open dir for sync {}: {e}", dir.display())))?;
        f.sync_all()
            .map_err(|e| Error::Io(format!("pso cache: fsync dir {}: {e}", dir.display())))
    }

    pub fn is_pid_alive(pid: u32) -> bool {
        if pid == 0 {
            return false;
        }
        if pid == std::process::id() {
            return true;
        }
        let rc = unsafe { kill(pid as i32, 0) };
        if rc == 0 {
            return true;
        }
        let err = std::io::Error::last_os_error();
        if err.kind() == std::io::ErrorKind::PermissionDenied {
            return true;
        }
        err.raw_os_error() != Some(ERRNO_ESRCH)
    }
}

#[cfg(not(unix))]
mod fs_sync {
    use std::path::Path;
    use crate::Error;

    pub struct DirLockGuard;

    pub fn lock_shared(_dir: &Path) -> Result<DirLockGuard, Error> {
        Ok(DirLockGuard)
    }
    pub fn lock_shared_if_present(_dir: &Path) -> Option<DirLockGuard> {
        Some(DirLockGuard)
    }
    pub fn lock_exclusive(_dir: &Path) -> Result<DirLockGuard, Error> {
        Ok(DirLockGuard)
    }
    pub fn try_lock_exclusive(_dir: &Path) -> Option<DirLockGuard> {
        Some(DirLockGuard)
    }
    pub fn sync_file(path: &Path) -> Result<(), Error> {
        let f = std::fs::File::open(path)
            .map_err(|e| Error::Io(format!("pso cache: open for sync {}: {e}", path.display())))?;
        f.sync_all()
            .map_err(|e| Error::Io(format!("pso cache: fsync {}: {e}", path.display())))
    }
    pub fn sync_dir(_dir: &Path) -> Result<(), Error> {
        Ok(())
    }
    pub fn is_pid_alive(pid: u32) -> bool {
        pid == std::process::id()
    }
}

fn write_file_durable(tmp: &Path, bytes: &[u8]) -> Result<(), Error> {
    let mut f = std::fs::File::create(tmp)
        .map_err(|e| Error::Io(format!("pso cache: create {}: {e}", tmp.display())))?;
    f.write_all(bytes)
        .map_err(|e| Error::Io(format!("pso cache: write {}: {e}", tmp.display())))?;
    f.sync_all()
        .map_err(|e| Error::Io(format!("pso cache: fsync {}: {e}", tmp.display())))
}

std::thread_local! {
    static ARCHIVE_ONLY_MODE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Executes `f` in archive-only mode on the current thread: [`PipelineCache::compute_pipeline`]
/// and [`PipelineCache::render_pipeline`] satisfy requests exclusively from in-memory dedup or
/// loaded `MTL4Archive`s, returning an error on miss without ever invoking `MTL4Compiler`,
/// incrementing failure counters, or marking the cache dirty.
pub fn run_archive_only<R>(f: impl FnOnce() -> R) -> R {
    struct Guard(bool);
    impl Drop for Guard {
        fn drop(&mut self) {
            ARCHIVE_ONLY_MODE.with(|c| c.set(self.0));
        }
    }
    let prev = ARCHIVE_ONLY_MODE.with(|c| c.replace(true));
    let _g = Guard(prev);
    f()
}

/// Returns `true` while executing inside [`run_archive_only`] on the current thread.
pub fn is_archive_only_mode() -> bool {
    ARCHIVE_ONLY_MODE.with(|c| c.get())
}

/// Cache resolution outcome for a single [`PipelineCache`] lookup or compilation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CacheOutcomeKind {
    /// Immediate hit in the in-memory `HashMap` without waiting or probing archives.
    MemoryHit,
    /// Hit in the in-memory `HashMap` after coalescing behind another thread's in-flight build.
    InFlightWaitHit,
    /// Loaded from an on-disk `MTL4Archive` without running `MTL4Compiler`.
    ArchiveHit,
    /// Compiled via `MTL4Compiler` (cold cache miss).
    Compiled,
}

impl CacheOutcomeKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::MemoryHit => "memory_hit",
            Self::InFlightWaitHit => "in_flight_wait_hit",
            Self::ArchiveHit => "archive_hit",
            Self::Compiled => "compiled",
        }
    }
}

/// Per-call timing and cache-outcome metadata returned by
/// [`PipelineCache::compute_pipeline_with_meta`] and [`PipelineCache::render_pipeline_with_meta`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CacheBuildMeta {
    pub outcome: CacheOutcomeKind,
    pub lookup_ns: u64,
    pub wait_ns: u64,
    pub compile_ns: u64,
}

/// Offline inspection summary of a device's Tier-2 `MTL4Archive` directory (no `MTL4Compiler`
/// created and no archives loaded into Metal).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeviceCacheSummary {
    pub device_identity: String,
    pub device_dir: PathBuf,
    pub archive_files: usize,
    pub index_files: usize,
    pub indexed_keys: usize,
    pub total_archive_bytes: u64,
    pub prewarmed_manifest_digests: Vec<u128>,
}

fn read_prewarmed_manifests(device_dir: &Path) -> HashSet<u128> {
    let mut out = HashSet::new();
    let Ok(text) = std::fs::read_to_string(device_dir.join(PREWARMED_MANIFESTS_FILE)) else {
        return out;
    };
    for line in text.lines() {
        let Some(tok) = line.split_whitespace().next() else {
            continue;
        };
        if let Ok(v) = u128::from_str_radix(tok.trim(), 16) {
            if v != 0 {
                out.insert(v);
            }
        }
    }
    out
}

fn write_prewarmed_manifests_locked(device_dir: &Path, digests: &HashSet<u128>) -> Result<(), Error> {
    let mut sorted: Vec<u128> = digests.iter().copied().filter(|&d| d != 0).collect();
    sorted.sort_unstable();
    let mut buf = String::with_capacity(sorted.len() * 33);
    for d in sorted {
        buf.push_str(&format!("{d:032x}\n"));
    }
    let dst = device_dir.join(PREWARMED_MANIFESTS_FILE);
    let tmp = ActiveTmpFile::new(device_dir.join(tmp_name_for(PREWARMED_MANIFESTS_FILE)));
    write_file_durable(tmp.path(), buf.as_bytes())?;
    std::fs::rename(tmp.path(), &dst)
        .map_err(|e| Error::Io(format!("pso cache: rename {}: {e}", dst.display())))?;
    tmp.disarm();
    fs_sync::sync_dir(device_dir)
}

fn read_compaction_state(device_dir: &Path) -> HashSet<String> {
    let mut out = HashSet::new();
    let Ok(text) = std::fs::read_to_string(device_dir.join(COMPACTION_STATE_FILE)) else {
        return out;
    };
    for line in text.lines() {
        let name = line.trim();
        if !name.is_empty()
            && !name.contains('/')
            && !name.contains('\\')
            && Path::new(name).extension().and_then(|e| e.to_str()) == Some(ARCHIVE_EXT)
        {
            out.insert(name.to_string());
        }
    }
    out
}

fn write_compaction_state_locked(
    device_dir: &Path,
    add_deferred: &[String],
    remove_deleted: &HashSet<String>,
) -> Result<(), Error> {
    let mut merged = read_compaction_state(device_dir);
    for del in remove_deleted {
        merged.remove(del);
    }
    for name in add_deferred {
        merged.insert(name.clone());
    }
    // Prune entries whose archive file no longer exists on disk.
    merged.retain(|name| device_dir.join(name).is_file());
    let dst = device_dir.join(COMPACTION_STATE_FILE);
    if merged.is_empty() {
        if dst.exists() {
            let _ = std::fs::remove_file(&dst);
            let _ = fs_sync::sync_dir(device_dir);
        }
        return Ok(());
    }
    let mut sorted: Vec<String> = merged.into_iter().collect();
    sorted.sort();
    let mut buf = String::new();
    for name in sorted {
        buf.push_str(&name);
        buf.push('\n');
    }
    let tmp = ActiveTmpFile::new(device_dir.join(tmp_name_for(COMPACTION_STATE_FILE)));
    write_file_durable(tmp.path(), buf.as_bytes())?;
    std::fs::rename(tmp.path(), &dst)
        .map_err(|e| Error::Io(format!("pso cache: rename {}: {e}", dst.display())))?;
    tmp.disarm();
    let _ = fs_sync::sync_dir(device_dir);
    Ok(())
}

/// Number of cold `MTL4Compiler` compiles between automatic mid-frame flush + compiler
/// resets (`PORT_IOS_PSO_RESET_BATCH`, default `12` on iOS, `0` = disabled on macOS).
/// Flushing + recreating `MTL4Compiler` releases Apple's internal LLVM/AGX compiler scratch
/// arenas and checkpoints newly compiled PSOs to disk before `Present()` runs.
fn pso_reset_batch() -> u64 {
    static B: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *B.get_or_init(|| {
        let default_batch: u64 = if cfg!(target_os = "ios") { 12 } else { 0 };
        std::env::var("PORT_IOS_PSO_RESET_BATCH")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .unwrap_or(default_batch)
    })
}

/// Snapshot of cache counters.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PipelineCacheStats {
    /// Requests served from the in-memory key map.
    pub memory_hits: u64,
    /// Pipelines loaded from an archive without compilation.
    pub archive_hits: u64,
    /// Pipelines built by the compiler. In compaction mode this includes archive-backed ones.
    pub compiles: u64,
    pub failures: u64,
    pub archives_loaded: u64,
    pub archives_written: u64,
    /// Archive files that failed to load (deleted).
    pub archives_rejected: u64,
    pub lookup_nanos: u64,
    pub compile_nanos: u64,
}

#[derive(Default)]
struct Counters {
    memory_hits: AtomicU64,
    archive_hits: AtomicU64,
    archive_probes: AtomicU64,
    in_flight_waits: AtomicU64,
    compiles: AtomicU64,
    failures: AtomicU64,
    archives_loaded: AtomicU64,
    archives_written: AtomicU64,
    archives_rejected: AtomicU64,
    lookup_nanos: AtomicU64,
    compile_nanos: AtomicU64,
}

/// Configuration for [`PipelineCache::open`].
#[derive(Debug, Clone)]
pub struct PipelineCacheConfig {
    /// Root directory (`None` = no disk caching: plain compiler + optional in-memory dedup).
    /// Archives live in `<dir>/<device id>/`.
    pub dir: Option<PathBuf>,
    pub max_archives: usize,
    /// Flush on drop (best effort).
    pub flush_on_drop: bool,
}

impl PipelineCacheConfig {
    /// `PORT_PSO_CACHE` / `AW2_PSO_CACHE` = directory, or `off`/`0`/empty to disable. The default is
    /// `<shader cache root>/pso`, which is off when `PORT_SHADER_CACHE`/`AW2_SHADER_CACHE` is off.
    /// `PORT_PSO_MAX_ARCHIVES` / `AW2_PSO_MAX_ARCHIVES` sets `max_archives`.
    pub fn from_env() -> Self {
        let dir = match std::env::var_os("PORT_PSO_CACHE")
            .or_else(|| std::env::var_os("AW2_PSO_CACHE"))
        {
            Some(v) if v.is_empty() || v == "0" || v == "off" => None,
            Some(v) => Some(PathBuf::from(v)),
            None => crate::CacheConfig::from_env().disk_dir.map(|d| d.join("pso")),
        };
        let max_archives = std::env::var("PORT_PSO_MAX_ARCHIVES")
            .or_else(|_| std::env::var("AW2_PSO_MAX_ARCHIVES"))
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(DEFAULT_MAX_ARCHIVES);
        Self { dir, max_archives, flush_on_drop: true }
    }
}

/// The serializer protocol isn't marked thread-safe in the bindings; it is only touched under
/// this mutex (flush). The compiler feeds it internally, which Metal synchronizes.
struct Serializer(Retained<ProtocolObject<dyn MTL4PipelineDataSetSerializer>>);
unsafe impl Send for Serializer {}

/// Bounded concurrency gate for cold `MTL4Compiler` jobs (prevents multi-thread
/// AIR/AGX compiler scratch spikes from tripping iOS Jetsam during level loads).
/// `limit == 0` disables throttling (unlimited concurrency).
struct CompileLimiter {
    limit: usize,
    active: Mutex<usize>,
    cv: Condvar,
}

struct CompilePermit<'a> {
    limiter: Option<&'a CompileLimiter>,
}

impl Drop for CompilePermit<'_> {
    fn drop(&mut self) {
        if let Some(l) = self.limiter {
            let mut active = l.active.lock().unwrap();
            *active = active.saturating_sub(1);
            l.cv.notify_one();
        }
    }
}

impl CompileLimiter {
    fn from_env() -> Self {
        let default_limit: usize = if cfg!(target_os = "ios") { 1 } else { 0 };
        let limit = std::env::var("PORT_MAX_PSO_COMPILES")
            .ok()
            .and_then(|v| v.trim().parse::<usize>().ok())
            .unwrap_or(default_limit);
        if limit > 0 {
            log::info!("pso cache: limiting concurrent cold MTL4Compiler jobs to {limit}");
        }
        Self { limit, active: Mutex::new(0), cv: Condvar::new() }
    }

    fn acquire(&self) -> CompilePermit<'_> {
        if self.limit == 0 {
            return CompilePermit { limiter: None };
        }
        let mut active = self.active.lock().unwrap();
        while *active >= self.limit {
            active = self.cv.wait(active).unwrap();
        }
        *active += 1;
        CompilePermit { limiter: Some(self) }
    }
}

struct InFlightSlot {
    done: Mutex<bool>,
    cv: Condvar,
}

/// Per-key singleflight table preventing duplicate concurrent archive probes and
/// `MTL4Compiler` invocations when multiple threads request the same PSO key.
#[derive(Default)]
struct InFlightTable {
    active: Mutex<HashMap<u128, Arc<InFlightSlot>>>,
}

struct InFlightGuard<'a> {
    table: &'a InFlightTable,
    key: u128,
    slot: Arc<InFlightSlot>,
}

impl Drop for InFlightGuard<'_> {
    fn drop(&mut self) {
        {
            let mut map = self.table.active.lock().unwrap();
            map.remove(&self.key);
        }
        {
            let mut done = self.slot.done.lock().unwrap();
            *done = true;
        }
        self.slot.cv.notify_all();
    }
}

#[derive(Default)]
struct BgFlushState {
    requested: bool,
    in_flight: bool,
    sync_waiters: usize,
    shutdown: bool,
}

struct LoadedShard {
    path: PathBuf,
    file_name: String,
    /// Only a complete, nonempty index can prove that the shard is safe to retire.
    indexed_keys: Option<Vec<(u8, u128)>>,
}

impl LoadedShard {
    /// Both the publication decision and retirement must use the same coverage proof.
    /// Called under the directory's exclusive lock.
    fn covered_by(&self, replacement_keys: &HashSet<(u8, u128)>) -> bool {
        let Some(opened) = &self.indexed_keys else {
            return false;
        };
        opened.iter().all(|key| replacement_keys.contains(key))
            && read_archive_index(&self.path)
                .and_then(ArchiveIndex::complete_keys)
                .is_some_and(|current| current == *opened)
    }
}

struct PendingFlush {
    tmp_archive: PathBuf,
    dst_archive: PathBuf,
    keys: Vec<(u8, u128)>,
    has_unkeyed: bool,
    archive_renamed: bool,
    tmp_guard: Option<ActiveTmpFile>,
}

#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FlushFailPoint {
    Serialize,
    SyncStaged,
    LockPublication,
    RenameArchive,
    WriteIndex,
    VerifyPublished,
}

/// Shared serializer & archive-writing state accessible from both foreground calls
/// and the background incremental serializer thread.
struct FlushCore {
    device: Retained<ProtocolObject<dyn MTLDevice>>,
    compiler: RwLock<Retained<ProtocolObject<dyn MTL4Compiler>>>,
    serializer: Mutex<Option<Serializer>>,
    /// `(kind, key)` pairs captured by the current `serializer` instance.
    serializer_keys: Mutex<HashSet<(u8, u128)>>,
    /// True if an unkeyed (`key == None`) pipeline was compiled into the current serializer.
    serializer_has_unkeyed: AtomicBool,
    /// Staged archive whose Metal serialization succeeded but whose durable publication
    /// (rename / `.idx` write / verification) has not yet completed; retried on the next `flush`.
    pending_flush: Mutex<Option<PendingFlush>>,
    /// Serializes `flush_inner` so `compile_lock` can be released during disk
    /// publication and compaction. Lock order: `flush_lock -> compile_lock -> serializer`.
    flush_lock: Mutex<()>,
    compile_lock: RwLock<()>,
    /// Pre-existing archive shards loaded at open (only demonstrably covered indexed shards may
    /// be deleted after a durably published & verified replacement).
    loaded_shards: Mutex<Vec<LoadedShard>>,
    /// Union of all `(kind, key)` entries present in verified `.idx` sidecars at open.
    initial_indexed_keys: HashSet<(u8, u128)>,
    /// Verified `(kind, key)` pairs durably published by this cache instance during compaction.
    published_compaction_keys: Mutex<HashSet<(u8, u128)>>,
    /// Paths of replacement archives durably published by this cache instance during compaction,
    /// re-verified on disk under `LOCK_EX` before any covered shard is deleted.
    published_compaction_archives: Mutex<Vec<PathBuf>>,
    /// `<dir>/<device id>` when disk caching is on.
    device_dir: Option<PathBuf>,
    compacting: AtomicBool,
    dirty: AtomicBool,
    compiles_since_flush: AtomicU64,
    counters: Counters,
    bg_mu: Mutex<BgFlushState>,
    bg_cv: Condvar,
    #[cfg(test)]
    fail_point: Mutex<Option<FlushFailPoint>>,
}
unsafe impl Send for FlushCore {}
unsafe impl Sync for FlushCore {}

fn idx_path(archive_path: &Path) -> PathBuf {
    archive_path.with_extension(IDX_EXT)
}

struct ArchiveIndex {
    keys: Vec<(u8, u128)>,
    // v1 never recorded this bit. Even a populated v1 index may omit pipeline states.
    has_unkeyed: Option<bool>,
}

impl ArchiveIndex {
    fn complete_keys(self) -> Option<Vec<(u8, u128)>> {
        (self.has_unkeyed == Some(false) && !self.keys.is_empty()).then_some(self.keys)
    }
}

/// Strictly read-only. An unusable sidecar falls back to probing the archive.
fn read_archive_index(archive_path: &Path) -> Option<ArchiveIndex> {
    let archive = std::fs::symlink_metadata(archive_path).ok()?;
    if !archive.is_file() || archive.len() == 0 {
        return None;
    }
    let idx = idx_path(archive_path);
    let file = crate::pso_manifest::open_regular_file_nofollow(idx.parent()?, Path::new(idx.file_name()?)).ok()?;
    let size = file.metadata().ok()?.len();
    decode_archive_index(std::io::BufReader::new(file), size, archive.len())
}

// The file can be sparse or replaced by a much larger regular file. Check
// the layout first. Grow only as ordered entries arrive, never from an
// untrusted row count. Keep the original XXH64 wire representation.
fn decode_archive_index(mut input: impl std::io::Read, size: u64, archive_len: u64) -> Option<ArchiveIndex> {
    let mut bytes = vec![0; 20];
    input.read_exact(&mut bytes).ok()?;
    if bytes[..4] != IDX_MAGIC || u64::from_le_bytes(bytes[8..16].try_into().ok()?) != archive_len {
        return None;
    }
    let count = u32::from_le_bytes(bytes[16..20].try_into().ok()?) as usize;
    let has_unkeyed = match u32::from_le_bytes(bytes[4..8].try_into().ok()?) {
        1 => None,
        IDX_VERSION => {
            bytes.resize(24, 0);
            input.read_exact(&mut bytes[20..]).ok()?;
            match u32::from_le_bytes(bytes[20..24].try_into().ok()?) {
                0 => Some(false),
                1 => Some(true),
                _ => return None,
            }
        }
        _ => return None,
    };
    let end = bytes.len().checked_add(count.checked_mul(17)?)?;
    if size != end.checked_add(8)? as u64 {
        return None;
    }
    let mut keys = Vec::new();
    while bytes.len() < end {
        let start = bytes.len();
        let extra = (end - start).min(256 * 17);
        bytes.try_reserve(extra).ok()?;
        bytes.resize(start + extra, 0);
        input.read_exact(&mut bytes[start..]).ok()?;
        keys.try_reserve(extra / 17).ok()?;
        for row in bytes[start..].chunks_exact(17) {
            let kind = row[0];
            if kind != KIND_COMPUTE && kind != KIND_RENDER {
                return None;
            }
            let key = u128::from_le_bytes(row[1..].try_into().ok()?);
            // Both writers canonicalize typed keys before checksumming.
            if keys.last().is_some_and(|last| *last >= (kind, key)) {
                return None;
            }
            keys.push((kind, key));
        }
    }
    let mut checksum = [0; 8];
    input.read_exact(&mut checksum).ok()?;
    if input.read(&mut [0]).ok()? != 0 || checksum != crate::hash::xxh64(&bytes, 0).to_le_bytes() {
        return None;
    }
    Some(ArchiveIndex { keys, has_unkeyed })
}

fn encode_archive_index(archive_len: u64, keys: &[(u8, u128)], has_unkeyed: bool) -> Vec<u8> {
    let mut sorted: Vec<(u8, u128)> = keys.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    let mut buf = Vec::with_capacity(32 + sorted.len() * 17);
    buf.extend_from_slice(&IDX_MAGIC);
    buf.extend_from_slice(&IDX_VERSION.to_le_bytes());
    buf.extend_from_slice(&archive_len.to_le_bytes());
    buf.extend_from_slice(&(sorted.len() as u32).to_le_bytes());
    buf.extend_from_slice(&u32::from(has_unkeyed).to_le_bytes());
    for &(kind, key) in &sorted {
        buf.push(kind);
        buf.extend_from_slice(&key.to_le_bytes());
    }
    let sum = crate::hash::xxh64(&buf, 0).to_le_bytes();
    buf.extend_from_slice(&sum);
    buf
}

fn write_archive_index_durable(
    archive_path: &Path,
    keys: &[(u8, u128)],
    has_unkeyed: bool,
) -> Result<(), Error> {
    let archive_len = std::fs::metadata(archive_path)
        .map_err(|e| Error::Io(format!("pso cache: stat {}: {e}", archive_path.display())))?
        .len();
    let buf = encode_archive_index(archive_len, keys, has_unkeyed);
    let dst = idx_path(archive_path);
    let base_name = dst
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| format!("index.{IDX_EXT}"));
    let tmp = ActiveTmpFile::new(dst.with_file_name(tmp_name_for(&base_name)));
    write_file_durable(tmp.path(), &buf)?;
    std::fs::rename(tmp.path(), &dst)
        .map_err(|e| Error::Io(format!("pso cache: rename {}: {e}", dst.display())))?;
    tmp.disarm();
    Ok(())
}

/// Verifies a durably published replacement archive + `.idx` sidecar on disk (and confirms Metal 4
/// opens the published archive when `verify_metal` is true) before any old shard may be removed.
fn verify_published_archive(
    device: &ProtocolObject<dyn MTLDevice>,
    archive_path: &Path,
    expected_keys: &[(u8, u128)],
    has_unkeyed: bool,
    verify_metal: bool,
) -> Result<HashSet<(u8, u128)>, Error> {
    check_archive_file(archive_path)?;
    let index = read_archive_index(archive_path).ok_or_else(|| {
        Error::Io(format!(
            "pso cache: published archive {} failed index verification",
            archive_path.display()
        ))
    })?;
    let expected_set: HashSet<(u8, u128)> = expected_keys.iter().copied().collect();
    if index.has_unkeyed != Some(has_unkeyed) {
        return Err(Error::Io(format!(
            "pso cache: published index coverage mismatch for {}",
            archive_path.display()
        )));
    }
    let disk_set: HashSet<(u8, u128)> = index.keys.into_iter().collect();
    if disk_set != expected_set {
        return Err(Error::Io(format!(
            "pso cache: published index key mismatch for {} (expected {}, got {})",
            archive_path.display(),
            expected_set.len(),
            disk_set.len()
        )));
    }
    if verify_metal {
        guarded("newArchiveWithURL (verify)", || {
            device.newArchiveWithURL_error(&url(archive_path))
        })
        .and_then(|r| r.map_err(|e| ns_err("newArchiveWithURL (verify)", &e)))?;
    }
    Ok(disk_set)
}

/// Collects the union of verified `(kind, key)` entries currently present on disk in `dir`
/// (excluding `exclude_path` if given). Called under `LOCK_EX`.
fn scan_on_disk_verified_keys(dir: &Path, exclude_path: Option<&Path>) -> HashSet<(u8, u128)> {
    let mut out = HashSet::new();
    let Ok(rd) = std::fs::read_dir(dir) else {
        return out;
    };
    for entry in rd.flatten() {
        let p = entry.path();
        if !p.is_file() || exclude_path == Some(p.as_path()) {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with(TMP_PREFIX) {
            continue;
        }
        if p.extension().and_then(|e| e.to_str()) != Some(ARCHIVE_EXT) {
            continue;
        }
        if let Some(index) = read_archive_index(&p) {
            out.extend(index.keys);
        }
    }
    out
}

/// Pipeline-state cache; see the [module docs](self). Thread-safe.
pub struct PipelineCache {
    // Fixed at open. An instrumented cache never loads or publishes device archives.
    validate_shaders: bool,
    flush_core: Arc<FlushCore>,
    bg_thread: Mutex<Option<std::thread::JoinHandle<()>>>,
    compile_limiter: CompileLimiter,
    post_batch_hook: Mutex<Option<fn()>>,
    archives: Vec<Retained<ProtocolObject<dyn MTL4Archive>>>,
    /// Persistent + runtime index mapping `(kind, key)` to the archive index holding it.
    key_to_archive: RwLock<HashMap<(u8, u128), usize>>,
    /// Legacy or corrupt-index archive indices that lack a verified `.idx` sidecar.
    unindexed_archives: Vec<usize>,
    /// Human-readable `MTLDevice.name | macOS build` identity string.
    device_id_str: String,
    /// Set of portable `PsoManifest` content digests already prewarmed into this device's archives.
    prewarmed_manifests: Mutex<HashSet<u128>>,
    flush_on_drop: bool,
    compute: RwLock<HashMap<u128, ComputePipeline>>,
    render: RwLock<HashMap<u128, RenderPipeline>>,
    in_flight_compute: InFlightTable,
    in_flight_render: InFlightTable,
    /// Shared/exclusive gate for Metal compiler XPC disconnect recovery:
    /// initial attempts take `.read()` (full concurrency), while retries after
    /// `XPC_ERROR_CONNECTION_INTERRUPTED` take `.write()` so a single bad shader
    /// crashing `MTLCompilerService` cannot repeatedly kill sibling retries.
    xpc_retry_gate: RwLock<()>,
}

// Metal's descriptor serializer records file URLs. Load the *same* AIR bytes
// from a file during an offline capture so metal-tt can resolve every library.
pub fn export_dir() -> Option<&'static Path> {
    static DIR: OnceLock<Option<PathBuf>> = OnceLock::new();
    DIR.get_or_init(|| {
        std::env::var_os("PORT_METAL_PIPELINE_EXPORT")
            .filter(|s| !s.is_empty() && crate::precompiled::active().is_none())
            .map(PathBuf::from)
    })
    .as_deref()
}

static LOOSE_UTILITY: OnceLock<PathBuf> = OnceLock::new();

/// Install the verified utility library before the first device lookup.
/// A sealed or exporting player must always use its own library.
pub fn install_loose_utility_library(file: PathBuf) -> Result<(), Error> {
    if crate::precompiled::sealed()
        || export_dir().is_some()
        || !file.is_absolute()
        || !file.is_file()
    {
        return Err(Error::InvalidInput(
            "invalid loose Metal utility library or active package".into(),
        ));
    }
    LOOSE_UTILITY
        .set(file)
        .map_err(|_| Error::InvalidInput("utility library already installed".into()))
}

/// During capture and in precompiled releases the runtime uses the same file-backed
/// Metal library. This keeps the utility function identities stable for archive lookup.
pub fn utility_library_path() -> Option<PathBuf> {
    if let Some(root) = export_dir() {
        let name = crate::precompiled::utility_library(rtz_fp_conversion_enabled());
        return Some(root.join(name));
    }
    if crate::precompiled::sealed() {
        return crate::precompiled::active()?.utility_path();
    }
    LOOSE_UTILITY.get().cloned()
}

pub fn library_from_file(device: &ProtocolObject<dyn MTLDevice>, file: &Path) -> Result<Library, Error> {
    device
        .newLibraryWithURL_error(&url(file))
        .map_err(|e| ns_err(&format!("loading {}", file.display()), &e))
}

pub fn export_library(
    device: &ProtocolObject<dyn MTLDevice>,
    shader: &crate::CompiledShader,
) -> Result<Option<Library>, Error> {
    let Some(dir) = export_dir() else { return Ok(None) };
    let file = dir.join(format!("{:032x}.metallib", shader.key));
    crate::cache::write_atomic(&file, &shader.metallib)
        .map_err(|e| Error::Io(format!("{}: {e}", file.display())))?;
    let file = file.canonicalize().map_err(|e| Error::Io(e.to_string()))?;
    library_from_file(device, &file).map(Some)
}

fn create_compiler_and_serializer(
    device: &ProtocolObject<dyn MTLDevice>,
    capture: bool,
) -> Result<(Retained<ProtocolObject<dyn MTL4Compiler>>, Option<Serializer>), Error> {
    objc2::rc::autoreleasepool(|_| {
        let desc = guarded("MTL4CompilerDescriptor::new", MTL4CompilerDescriptor::new)?;
        desc.setLabel(Some(&NSString::from_str("aw2 pipeline cache")));
        let serializer = capture.then(|| {
            match guarded("newPipelineDataSetSerializerWithDescriptor", || {
                let sd = MTL4PipelineDataSetSerializerDescriptor::new();
                sd.setConfiguration(if export_dir().is_some() {
                    MTL4PipelineDataSetSerializerConfiguration::CaptureDescriptors
                } else {
                    MTL4PipelineDataSetSerializerConfiguration::CaptureBinaries
                });
                device.newPipelineDataSetSerializerWithDescriptor(&sd)
            }) {
                Ok(s) => Some(s),
                Err(e) => {
                    log::warn!("pso cache: serializer unavailable ({e}); continuing without archive capture");
                    None
                }
            }
        }).flatten();
        if let Some(s) = &serializer {
            desc.setPipelineDataSetSerializer(Some(s));
        }
        let compiler = guarded("newCompilerWithDescriptor", || device.newCompilerWithDescriptor_error(&desc))
            .and_then(|r| r.map_err(|e| ns_err("newCompilerWithDescriptor", &e)))?;
        Ok((compiler, serializer.map(Serializer)))
    })
}

fn ns_err(what: &str, e: &NSError) -> Error {
    Error::Metal(format!("{what}: {}", e.localizedDescription()))
}

const XPC_RETRY_BACKOFFS_MS: &[u64] = &[50, 150];

fn is_transient_xpc_interrupt(err: &Error) -> bool {
    let Error::Metal(msg) = err else {
        return false;
    };
    !msg.contains("Objective-C exception")
        && (msg.contains("XPC_ERROR_CONNECTION_INTERRUPTED")
            || msg.contains("interrupted connection"))
}

/// Retries a Metal compiler call when Apple's out-of-process `MTLCompilerService`
/// XPC helper restarts while concurrent threads are compiling pipelines/libraries.
///
/// Initial attempts (`attempt == 0`) hold `gate.read()` so normal multi-threaded
/// compilation runs at full concurrency. Retries (`attempt >= 1`) hold `gate.write()`
/// so each retrying shader runs in isolation after the backoff, preventing a single
/// crashing shader from repeatedly taking down sibling threads in lockstep.
fn retry_on_xpc_interrupt<T>(
    what: &str,
    gate: &RwLock<()>,
    backoffs_ms: &[u64],
    mut f: impl FnMut() -> Result<T, Error>,
) -> Result<T, Error> {
    let mut attempt = 0usize;
    loop {
        let res = if attempt == 0 {
            let _shared = gate.read().unwrap();
            f()
        } else {
            let wait_ms = backoffs_ms[attempt - 1];
            let _exclusive = gate.write().unwrap();
            if wait_ms > 0 {
                std::thread::sleep(Duration::from_millis(wait_ms));
            }
            f()
        };
        match res {
            Ok(v) => return Ok(v),
            Err(e) if attempt < backoffs_ms.len() && is_transient_xpc_interrupt(&e) => {
                let wait_ms = backoffs_ms[attempt];
                attempt += 1;
                log::warn!(
                    "pso cache: {what} hit transient Metal compiler XPC disconnect (serialized retry {attempt}/{} after {wait_ms}ms): {e}",
                    backoffs_ms.len()
                );
            }
            Err(e) => return Err(e),
        }
    }
}

/// Runs Metal calls that report misuse by raising an Objective-C exception (which would
/// otherwise abort the process across the Rust boundary) and turns the exception into an error.
fn guarded<R>(what: &str, f: impl FnOnce() -> R) -> Result<R, Error> {
    objc2::exception::catch(std::panic::AssertUnwindSafe(f)).map_err(|e| {
        Error::Metal(format!("{what}: Objective-C exception: {}", e.map_or_else(|| "nil".to_string(), |e| format!("{e:?}"))))
    })
}

fn check_archive_file(p: &Path) -> Result<(), Error> {
    crate::precompiled::check_archive_file(p).map_err(|e| Error::Io(e.to_string()))
}

fn url(p: &Path) -> Retained<NSURL> {
    NSURL::fileURLWithPath(&NSString::from_str(&p.to_string_lossy()))
}

fn nanos(t: Instant) -> u64 {
    t.elapsed().as_nanos() as u64
}

/// Walk Apple `MTLToolsObject.baseObject` wrappers (e.g. `MTLDebugDevice` ->
/// `MTLGPUDebugDevice` -> `AGXDevice`) to detect active Metal GPU Shader Validation
/// even when layered underneath API validation or GPU capture wrappers.
fn has_gpu_debug_wrapper(obj: &AnyObject) -> bool {
    let mut cur: *const AnyObject = obj as *const _;
    for _ in 0..8 {
        if cur.is_null() {
            break;
        }
        let cls: &AnyClass = unsafe { objc2::msg_send![cur, class] };
        if cls.name().to_str().is_ok_and(|s| s.contains("GPUDebug")) {
            return true;
        }
        let has_base: bool =
            unsafe { objc2::msg_send![cur, respondsToSelector: objc2::sel!(baseObject)] };
        if !has_base {
            break;
        }
        let next: *const AnyObject = unsafe { objc2::msg_send![cur, baseObject] };
        if next.is_null() || next == cur {
            break;
        }
        cur = next;
    }
    false
}

/// Detect an explicit validation request or a GPU validation layer attached
/// by the debugger. Both the descriptor and the device cache must agree. A
/// wrapper by itself does not prove the returned PSO is instrumented.
pub fn shader_validation_requested(device: &ProtocolObject<dyn MTLDevice>) -> bool {
    if std::env::var_os("MTL_SHADER_VALIDATION").as_deref() == Some(std::ffi::OsStr::new("1")) {
        return true;
    }
    // SAFETY: Objective-C protocol references point at live Objective-C objects.
    has_gpu_debug_wrapper(unsafe { &*(device as *const _ as *const AnyObject) })
        || device.newCommandBuffer().is_some_and(|cb| {
            has_gpu_debug_wrapper(unsafe { &*(Retained::as_ptr(&cb) as *const AnyObject) })
        })
}

/// Identity that pipeline binaries are valid for: GPU name + OS version/build.
pub fn device_identity(device: &ProtocolObject<dyn MTLDevice>) -> String {
    let os = NSProcessInfo::processInfo().operatingSystemVersionString();
    format!("{} | {}", device.name(), os)
}

/// Directory name for [`device_identity`]: a readable GPU name plus a hash of the full identity.
pub fn device_dir_name(device: &ProtocolObject<dyn MTLDevice>) -> String {
    let id = device_identity(device);
    let name: String = device
        .name()
        .to_string()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '-' })
        .collect();
    format!("{}-{:016x}", name.trim_matches('-'), crate::hash::xxh64(id.as_bytes(), 0))
}

/// Inspects a device's Tier-2 `MTL4Archive` directory on disk without opening Metal archives or
/// creating an `MTL4Compiler`.
pub fn inspect_device_cache(
    pso_root: &Path,
    device: &ProtocolObject<dyn MTLDevice>,
) -> DeviceCacheSummary {
    let dev_id = device_identity(device);
    let dev_dir = pso_root.join(device_dir_name(device));
    let mut summary = DeviceCacheSummary {
        device_identity: dev_id,
        device_dir: dev_dir.clone(),
        ..Default::default()
    };
    if !dev_dir.is_dir() {
        return summary;
    }
    let _lock = fs_sync::lock_shared_if_present(&dev_dir);
    let mut digests: Vec<u128> = read_prewarmed_manifests(&dev_dir).into_iter().collect();
    digests.sort_unstable();
    summary.prewarmed_manifest_digests = digests;
    if let Ok(rd) = std::fs::read_dir(&dev_dir) {
        for entry in rd.flatten() {
            let p = entry.path();
            if !p.is_file() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with(TMP_PREFIX) {
                continue;
            }
            match p.extension().and_then(|e| e.to_str()) {
                Some(ARCHIVE_EXT) => {
                    summary.archive_files += 1;
                    summary.total_archive_bytes += std::fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
                    if let Some(index) = read_archive_index(&p) {
                        summary.indexed_keys += index.keys.len();
                    }
                }
                Some(IDX_EXT) => {
                    summary.index_files += 1;
                }
                _ => {}
            }
        }
    }
    summary
}

impl PipelineCache {
    /// Opens the cache configured by [`PipelineCacheConfig::from_env`].
    pub fn from_env(device: &ProtocolObject<dyn MTLDevice>) -> Result<Self, Error> {
        Self::open(device, &PipelineCacheConfig::from_env())
    }

    /// Creates the compiler and loads the device's archives. If the directory is unusable,
    /// it logs and continues without disk caching.
    pub fn open(device: &ProtocolObject<dyn MTLDevice>, config: &PipelineCacheConfig) -> Result<Self, Error> {
        let device_id_str = device_identity(device);
        log::info!("pso cache: opening for device {device_id_str}");
        let validate_shaders = shader_validation_requested(device);
        if validate_shaders && export_dir().is_some() {
            return Err(Error::InvalidInput(
                "Metal descriptor export requires uninstrumented production pipelines".into(),
            ));
        }
        // The archive key describes the production descriptor. A debug
        // pipeline is a different GPU program. Do not probe, serialize or
        // mark a manifest prewarmed against a production store in this mode.
        // Archive-only lookups still refuse to compile on a miss.
        let mut device_dir = if validate_shaders {
            log::info!("pso cache: shader validation requested, using memory only");
            None
        } else {
            config.dir.as_ref().map(|d| d.join(device_dir_name(device)))
        };
        if let Some(d) = &device_dir {
            if let Err(e) = std::fs::create_dir_all(d) {
                log::warn!("pso cache: cannot create {}: {e}; disk caching off", d.display());
                device_dir = None;
            } else {
                let _ = std::fs::write(d.join("device.txt"), &device_id_str);
            }
        }
        let counters = Counters::default();

        let mut archives = Vec::new();
        let mut loaded_shards: Vec<LoadedShard> = Vec::new();
        let mut initial_indexed_keys: HashSet<(u8, u128)> = HashSet::new();
        let mut key_to_archive: HashMap<(u8, u128), usize> = HashMap::new();
        let mut unindexed_archives: Vec<usize> = Vec::new();
        let mut deferred_shards: HashSet<String> = HashSet::new();
        let mut corrupt_archives: Vec<PathBuf> = Vec::new();
        let mut stale_tmps: Vec<(PathBuf, Option<u32>)> = Vec::new();
        let mut orphan_idxs: Vec<PathBuf> = Vec::new();
        let mut prewarmed_manifests: HashSet<u128> = HashSet::new();

        if let Some(d) = &device_dir {
            let shared_lock = fs_sync::lock_shared(d).ok();
            deferred_shards = read_compaction_state(d);
            prewarmed_manifests = read_prewarmed_manifests(d);
            let mut files: Vec<PathBuf> = std::fs::read_dir(d)
                .map(|it| it.filter_map(|e| e.ok().map(|e| e.path())).collect())
                .unwrap_or_default();
            files.sort();
            let mut live_archives: HashSet<PathBuf> = HashSet::new();
            let mut all_idxs: Vec<PathBuf> = Vec::new();
            for p in files {
                let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                if name.starts_with(TMP_PREFIX) {
                    stale_tmps.push((p, parse_tmp_pid(&name)));
                    continue;
                }
                if p.extension().and_then(|e| e.to_str()) == Some(IDX_EXT) {
                    all_idxs.push(p);
                    continue;
                }
                if p.extension().and_then(|e| e.to_str()) != Some(ARCHIVE_EXT) {
                    continue;
                }
                // Metal raises (doesNotRecognizeSelector inside MTL4ArchiveImpl::loadFromURL)
                // on a garbage file and is left unstable afterwards, so check the container first.
                let r = check_archive_file(&p).and_then(|()| {
                    guarded("newArchiveWithURL", || device.newArchiveWithURL_error(&url(&p)))
                        .and_then(|r| r.map_err(|e| ns_err("newArchiveWithURL", &e)))
                });
                match r {
                    Ok(a) => {
                        let slot = archives.len();
                        let indexed_keys = if let Some(index) = read_archive_index(&p) {
                            for &key in &index.keys {
                                key_to_archive.insert(key, slot);
                                initial_indexed_keys.insert(key);
                            }
                            index.complete_keys()
                        } else {
                            unindexed_archives.push(slot);
                            None
                        };
                        live_archives.insert(p.clone());
                        archives.push(a);
                        loaded_shards.push(LoadedShard {
                            path: p,
                            file_name: name,
                            indexed_keys,
                        });
                        counters.archives_loaded.fetch_add(1, Ordering::Relaxed);
                    }
                    Err(e) => {
                        log::warn!("pso cache: dropping unreadable archive {}: {e}", p.display());
                        corrupt_archives.push(p);
                        counters.archives_rejected.fetch_add(1, Ordering::Relaxed);
                    }
                }
            }
            for ip in all_idxs {
                let matching_archive = ip.with_extension(ARCHIVE_EXT);
                if !live_archives.contains(&matching_archive) {
                    orphan_idxs.push(ip);
                }
            }
            drop(shared_lock);

            // Perform destructive housekeeping ONLY under `LOCK_EX` so concurrent readers/writers
            // never observe torn deletes or lose live staged `tmp-*` files.
            if !corrupt_archives.is_empty() {
                if let Ok(_ex_lock) = fs_sync::lock_exclusive(d) {
                    for p in &corrupt_archives {
                        let _ = std::fs::remove_file(p);
                        let _ = std::fs::remove_file(idx_path(p));
                    }
                    // Rejecting a corrupt archive means previously cached binaries may be lost;
                    // clear the prewarmed-manifest ledger so selective repair can recover them.
                    let _ = std::fs::remove_file(d.join(PREWARMED_MANIFESTS_FILE));
                    prewarmed_manifests.clear();
                    let _ = fs_sync::sync_dir(d);
                }
            }
            if !stale_tmps.is_empty() || !orphan_idxs.is_empty() {
                if let Some(_ex_lock) = fs_sync::try_lock_exclusive(d) {
                    let active = active_tmp_files().lock().unwrap();
                    let my_pid = std::process::id();
                    for (tp, owner_pid) in stale_tmps {
                        if active.contains(&tp) {
                            continue;
                        }
                        let safe_to_remove = match owner_pid {
                            Some(pid) if pid == my_pid => true,
                            Some(pid) => !fs_sync::is_pid_alive(pid),
                            None => true,
                        };
                        if safe_to_remove {
                            let _ = std::fs::remove_file(&tp);
                        }
                    }
                    drop(active);
                    for ip in orphan_idxs {
                        let matching_archive = ip.with_extension(ARCHIVE_EXT);
                        if !matching_archive.exists() {
                            let _ = std::fs::remove_file(&ip);
                        }
                    }
                }
            }
        }

        let (compiler, serializer) = create_compiler_and_serializer(device, device_dir.is_some())?;
        let non_deferred_eligible = loaded_shards
            .iter()
            .filter(|s| s.indexed_keys.is_some() && !deferred_shards.contains(&s.file_name))
            .count();
        let compacting = device_dir.is_some()
            && serializer.is_some()
            && non_deferred_eligible > config.max_archives.max(1);
        if !archives.is_empty() {
            log::info!(
                "pso cache: loaded {} archive(s) ({} indexed keys, {} unindexed, {} deferred)",
                archives.len(),
                key_to_archive.len(),
                unindexed_archives.len(),
                loaded_shards
                    .iter()
                    .filter(|s| s.indexed_keys.is_some() && deferred_shards.contains(&s.file_name))
                    .count()
            );
        }
        if compacting {
            log::info!(
                "pso cache: {} compactable archive(s) > {}; compacting this session",
                non_deferred_eligible,
                config.max_archives
            );
        }
        // A metal-tt archive can contain several GPU slices. Probe it read-only.
        // Keep it outside loaded_shards so compaction can never retire the signed file.
        if let Some(bundle) = crate::precompiled::active() {
            for file in bundle.native_archives() {
                let loaded = check_archive_file(&file).and_then(|()| {
                    guarded("open bundled Metal archive", || {
                        device.newArchiveWithURL_error(&url(&file))
                    })?
                    .map_err(|e| ns_err("open bundled Metal archive", &e))
                });
                match loaded {
                    Ok(archive) => {
                        unindexed_archives.push(archives.len());
                        archives.push(archive);
                        log::info!("pso cache: loaded read-only bundled Metal archive");
                    }
                    Err(e) => log::warn!("bundled Metal archive unavailable on {device_id_str}, rebuilding from bundled shaders: {e}"),
                }
            }
        }
        let flush_core = Arc::new(FlushCore {
            device: objc2::Message::retain(device),
            compiler: RwLock::new(compiler),
            serializer: Mutex::new(serializer),
            serializer_keys: Mutex::new(HashSet::new()),
            serializer_has_unkeyed: AtomicBool::new(false),
            pending_flush: Mutex::new(None),
            flush_lock: Mutex::new(()),
            compile_lock: RwLock::new(()),
            loaded_shards: Mutex::new(loaded_shards),
            initial_indexed_keys,
            published_compaction_keys: Mutex::new(HashSet::new()),
            published_compaction_archives: Mutex::new(Vec::new()),
            device_dir,
            compacting: AtomicBool::new(compacting),
            dirty: AtomicBool::new(false),
            compiles_since_flush: AtomicU64::new(0),
            counters,
            bg_mu: Mutex::new(BgFlushState::default()),
            bg_cv: Condvar::new(),
            #[cfg(test)]
            fail_point: Mutex::new(None),
        });
        Ok(Self {
            validate_shaders,
            flush_core,
            bg_thread: Mutex::new(None),
            compile_limiter: CompileLimiter::from_env(),
            post_batch_hook: Mutex::new(None),
            archives,
            key_to_archive: RwLock::new(key_to_archive),
            unindexed_archives,
            device_id_str,
            prewarmed_manifests: Mutex::new(prewarmed_manifests),
            flush_on_drop: config.flush_on_drop,
            compute: RwLock::new(HashMap::new()),
            render: RwLock::new(HashMap::new()),
            in_flight_compute: InFlightTable::default(),
            in_flight_render: InFlightTable::default(),
            xpc_retry_gate: RwLock::new(()),
        })
    }

    /// The compiler pipelines are built with. The D3D12 layer can use it for everything else
    /// too, e.g. `newLibraryWithDescriptor`. Pipelines built on it directly are also captured
    /// for the next archive.
    pub fn compiler(&self) -> Retained<ProtocolObject<dyn MTL4Compiler>> {
        self.flush_core.compiler.read().unwrap().clone()
    }

    /// Register a callback invoked after an automatic mid-frame PSO batch flush + compiler
    /// reset (`PORT_IOS_PSO_RESET_BATCH`), e.g. to trim transient `MTLLibrary` / metallib
    /// caches and trigger Darwin malloc pressure relief.
    pub fn set_post_batch_hook(&self, hook: fn()) {
        *self.post_batch_hook.lock().unwrap() = Some(hook);
    }

    /// Directory holding this device's archives (`None` = disk caching off).
    pub fn dir(&self) -> Option<&Path> {
        self.flush_core.device_dir.as_deref()
    }

    /// Parent root directory containing per-device subdirectories (`None` = disk caching off).
    pub fn root_dir(&self) -> Option<&Path> {
        self.flush_core.device_dir.as_deref().and_then(Path::parent)
    }

    /// Human-readable `MTLDevice.name | macOS build` identity string.
    pub fn device_identity_str(&self) -> &str {
        &self.device_id_str
    }

    /// True when disk caching is active and this `(GPU, OS build)` directory has zero loaded
    /// `MTL4Archive` binaries (i.e. first launch on a new Mac or after a macOS update).
    pub fn is_cold_device(&self) -> bool {
        self.flush_core.device_dir.is_some() && self.archives.is_empty()
    }

    /// Number of `MTL4Archive` files loaded for this device at open.
    pub fn loaded_archive_count(&self) -> usize {
        self.archives.len()
    }

    /// Number of `(kind, key)` entries indexed via verified `.idx` sidecars across loaded archives.
    pub fn indexed_key_count(&self) -> usize {
        self.key_to_archive.read().unwrap().len()
    }

    /// Number of loaded archives lacking a verified `.idx` sidecar.
    pub fn unindexed_archive_count(&self) -> usize {
        self.unindexed_archives.len()
    }

    /// True if `key` is indexed in a loaded compute archive.
    pub fn has_indexed_compute_key(&self, key: u128) -> bool {
        self.key_to_archive.read().unwrap().contains_key(&(KIND_COMPUTE, key))
    }

    /// True if `key` is indexed in a loaded render/mesh archive.
    pub fn has_indexed_render_key(&self, key: u128) -> bool {
        self.key_to_archive.read().unwrap().contains_key(&(KIND_RENDER, key))
    }

    /// True if a portable `PsoManifest` with `digest` has already been prewarmed into this
    /// `(GPU, OS build)` archive directory.
    pub fn is_manifest_prewarmed(&self, digest: u128) -> bool {
        digest != 0 && self.prewarmed_manifests.lock().unwrap().contains(&digest)
    }

    /// Records `digest` as prewarmed for this `(GPU, OS build)` directory and persists the
    /// ledger to `<device_dir>/prewarmed_manifests.txt`.
    pub fn mark_manifest_prewarmed(&self, digest: u128) -> Result<(), Error> {
        if digest == 0 {
            return Ok(());
        }
        let mut set = self.prewarmed_manifests.lock().unwrap();
        if set.contains(&digest) {
            return Ok(());
        }
        if let Some(dir) = self.flush_core.device_dir.as_deref() {
            let _ex_lock = fs_sync::lock_exclusive(dir)?;
            let mut merged = read_prewarmed_manifests(dir);
            merged.insert(digest);
            write_prewarmed_manifests_locked(dir, &merged)?;
            *set = merged;
        } else {
            set.insert(digest);
        }
        Ok(())
    }

    pub fn is_compacting(&self) -> bool {
        self.flush_core.is_compacting()
    }

    #[cfg(test)]
    pub(crate) fn set_flush_fail_point(&self, fp: Option<FlushFailPoint>) {
        *self.flush_core.fail_point.lock().unwrap() = fp;
    }

    /// Total individual `MTL4Archive` lookup calls issued (for diagnostics/tests verifying
    /// indexed O(1) lookups and 0-probe misses).
    pub fn archive_probes(&self) -> u64 {
        self.flush_core.counters.archive_probes.load(Ordering::Relaxed)
    }

    /// Number of threads that coalesced behind an already in-flight compile for the same key.
    pub fn in_flight_waits(&self) -> u64 {
        self.flush_core.counters.in_flight_waits.load(Ordering::Relaxed)
    }

    fn task_options(&self) -> Option<Retained<MTL4CompilerTaskOptions>> {
        (self.flush_core.is_compacting() && !self.archives.is_empty()).then(|| {
            let o = MTL4CompilerTaskOptions::new();
            o.setLookupArchives(Some(&NSArray::from_retained_slice(&self.archives)));
            o
        })
    }

    fn probe_archive<P>(
        &self,
        archive: &ProtocolObject<dyn MTL4Archive>,
        from_archive: &impl Fn(&ProtocolObject<dyn MTL4Archive>) -> Result<P, Retained<NSError>>,
    ) -> Option<P> {
        self.flush_core.counters.archive_probes.fetch_add(1, Ordering::Relaxed);
        let r = guarded("archive lookup", || from_archive(archive));
        if let Err(e) = &r {
            log::warn!("pso cache: {e}");
        }
        match r {
            Ok(Ok(p)) => Some(p),
            _ => None,
        }
    }

    fn build<P: Clone>(
        &self,
        kind: u8,
        key: Option<u128>,
        memo: &RwLock<HashMap<u128, P>>,
        in_flight: &InFlightTable,
        from_archive: impl Fn(&ProtocolObject<dyn MTL4Archive>) -> Result<P, Retained<NSError>>,
        compile: impl Fn(&ProtocolObject<dyn MTL4Compiler>, Option<&MTL4CompilerTaskOptions>) -> Result<P, Retained<NSError>>,
        validation: impl Fn(&P) -> MTLShaderValidation,
        what: &str,
    ) -> Result<(P, CacheBuildMeta), Error> {
        // 1. Fast path + per-key singleflight deduplication so concurrent requests for
        //    the same PSO key never perform redundant archive probes or MTL4Compiler builds.
        let mut waited_ns: u64 = 0;
        let mut waited_in_flight = false;
        let _in_flight_guard = if let Some(k) = key {
            loop {
                if let Some(p) = memo.read().unwrap().get(&k) {
                    self.flush_core.counters.memory_hits.fetch_add(1, Ordering::Relaxed);
                    return Ok((
                        p.clone(),
                        CacheBuildMeta {
                            outcome: if waited_in_flight {
                                CacheOutcomeKind::InFlightWaitHit
                            } else {
                                CacheOutcomeKind::MemoryHit
                            },
                            lookup_ns: 0,
                            wait_ns: waited_ns,
                            compile_ns: 0,
                        },
                    ));
                }
                let wait_slot = {
                    let mut map = in_flight.active.lock().unwrap();
                    if let Some(p) = memo.read().unwrap().get(&k) {
                        self.flush_core.counters.memory_hits.fetch_add(1, Ordering::Relaxed);
                        return Ok((
                            p.clone(),
                            CacheBuildMeta {
                                outcome: if waited_in_flight {
                                    CacheOutcomeKind::InFlightWaitHit
                                } else {
                                    CacheOutcomeKind::MemoryHit
                                },
                                lookup_ns: 0,
                                wait_ns: waited_ns,
                                compile_ns: 0,
                            },
                        ));
                    }
                    if let Some(existing) = map.get(&k) {
                        Some(existing.clone())
                    } else {
                        let slot = Arc::new(InFlightSlot {
                            done: Mutex::new(false),
                            cv: Condvar::new(),
                        });
                        map.insert(k, slot.clone());
                        drop(map);
                        break Some(InFlightGuard { table: in_flight, key: k, slot });
                    }
                };
                if let Some(slot) = wait_slot {
                    self.flush_core.counters.in_flight_waits.fetch_add(1, Ordering::Relaxed);
                    let tw = Instant::now();
                    let mut done = slot.done.lock().unwrap();
                    while !*done {
                        done = slot.cv.wait(done).unwrap();
                    }
                    waited_ns = waited_ns.saturating_add(nanos(tw));
                    waited_in_flight = true;
                }
            }
        } else {
            None
        };

        let archive_only = is_archive_only_mode();
        let mut did_compile = false;
        let mut lookup_ns: u64 = 0;
        let mut compile_ns: u64 = 0;
        let mut outcome = CacheOutcomeKind::Compiled;
        let p = objc2::rc::autoreleasepool(|_| -> Result<P, Error> {
            if (!self.flush_core.is_compacting() || archive_only) && !self.archives.is_empty() {
                let t = Instant::now();
                let hit = if let Some(k) = key {
                    let indexed_slot = self.key_to_archive.read().unwrap().get(&(kind, k)).copied();
                    let mut found = None;
                    if let Some(idx) = indexed_slot {
                        if let Some(a) = self.archives.get(idx) {
                            found = self.probe_archive(a, &from_archive);
                        }
                    }
                    if found.is_none() {
                        // Only probe legacy archives that lack a verified `.idx` sidecar;
                        // indexed archives are skipped in O(1) without touching ObjC/catch.
                        for &idx in &self.unindexed_archives {
                            if Some(idx) == indexed_slot {
                                continue;
                            }
                            if let Some(p) = self.probe_archive(&self.archives[idx], &from_archive) {
                                self.key_to_archive.write().unwrap().insert((kind, k), idx);
                                found = Some(p);
                                break;
                            }
                        }
                    }
                    found
                } else {
                    let mut found = None;
                    for a in &self.archives {
                        if let Some(p) = self.probe_archive(a, &from_archive) {
                            found = Some(p);
                            break;
                        }
                    }
                    found
                };
                lookup_ns = nanos(t);
                self.flush_core.counters.lookup_nanos.fetch_add(lookup_ns, Ordering::Relaxed);
                if let Some(p) = hit {
                    self.flush_core.counters.archive_hits.fetch_add(1, Ordering::Relaxed);
                    outcome = CacheOutcomeKind::ArchiveHit;
                    return Ok(p);
                }
            }
            if archive_only {
                return Err(Error::Metal(format!("{what}: archive-only cache miss")));
            }
            let tp = Instant::now();
            let _permit = self.compile_limiter.acquire();
            waited_ns = waited_ns.saturating_add(nanos(tp));
            // Another worker may have finished compiling this exact key while we waited.
            if let Some(k) = key {
                if let Some(p) = memo.read().unwrap().get(&k) {
                    self.flush_core.counters.memory_hits.fetch_add(1, Ordering::Relaxed);
                    outcome = CacheOutcomeKind::InFlightWaitHit;
                    return Ok(p.clone());
                }
            }
            let t = Instant::now();
            let r = retry_on_xpc_interrupt(what, &self.xpc_retry_gate, XPC_RETRY_BACKOFFS_MS, || {
                // Re-acquire locks per attempt so we never hold `compile_lock` or `compiler`
                // across retry backoff sleeps, while still keeping `compile_lock` held from a
                // successful compile through serializer key/dirty updates.
                let opts = self.task_options();
                let _compile_guard = self.flush_core.compile_lock.read().unwrap();
                let compiler = self.flush_core.compiler.read().unwrap();
                let res = guarded(what, || compile(&*compiler, opts.as_deref()))
                    .and_then(|r| r.map_err(|e| ns_err(what, &e)))
                    .and_then(|p| {
                        // A banner or a descriptor can disagree with the returned state.
                        // Refuse the result before crediting the build or waking waiters
                        // with an uninstrumented entry under this key.
                        if self.validate_shaders && guarded(what, || validation(&p))? != MTLShaderValidation::Enabled {
                            return Err(Error::Metal(format!("shader validation requested but inactive for {what}")));
                        }
                        Ok(p)
                    });
                drop(compiler);
                if res.is_ok() {
                    if let Some(k) = key {
                        self.flush_core.serializer_keys.lock().unwrap().insert((kind, k));
                    } else {
                        self.flush_core.serializer_has_unkeyed.store(true, Ordering::Release);
                    }
                    self.flush_core.counters.compiles.fetch_add(1, Ordering::Relaxed);
                    self.flush_core.compiles_since_flush.fetch_add(1, Ordering::Relaxed);
                    self.flush_core.dirty.store(true, Ordering::Release);
                    did_compile = true;
                }
                res
            });
            compile_ns = nanos(t);
            self.flush_core.counters.compile_nanos.fetch_add(compile_ns, Ordering::Relaxed);
            match r {
                Ok(p) => {
                    outcome = CacheOutcomeKind::Compiled;
                    Ok(p)
                }
                Err(e) => {
                    self.flush_core.counters.failures.fetch_add(1, Ordering::Relaxed);
                    Err(e)
                }
            }
        })?;
        let out = if let Some(k) = key {
            // Insert before releasing `_in_flight_guard` so waking waiters immediately hit `memo`.
            memo.write().unwrap().entry(k).or_insert(p).clone()
        } else {
            p
        };
        drop(_in_flight_guard);
        if did_compile && !self.flush_core.is_compacting() {
            let batch = pso_reset_batch();
            if batch > 0 && self.flush_core.compiles_since_flush.load(Ordering::Relaxed) >= batch {
                match self.flush_and_reset_compiler_if_dirty() {
                    Ok(Some(_)) => {
                        if let Some(hook) = *self.post_batch_hook.lock().unwrap() {
                            hook();
                        }
                    }
                    Ok(None) => {}
                    Err(e) => {
                        log::warn!("pso cache: mid-frame batch flush/reset failed: {e}");
                    }
                }
            }
        }
        Ok((
            out,
            CacheBuildMeta {
                outcome,
                lookup_ns,
                wait_ns: waited_ns,
                compile_ns,
            },
        ))
    }

    /// Compiles an MSL source string into a [`MTLLibrary`] using this cache's [`MTL4Compiler`]
    /// and [`LANGUAGE_VERSION_4_1`] (`MTLLanguageVersion4_1` / macOS 27), falling back to
    /// Metal 4.0 / default language version on older macOS builds.
    pub fn library_from_source(&self, name: &str, source: &str) -> Result<Library, Error> {
        self.library_from_source_with_opts(name, source, false)
    }

    /// Like [`Self::library_from_source`], optionally forcing `MTLMathMode::Fast` and
    /// `MTLMathFloatingPointFunctions::Fast` on [`MTLCompileOptions`]. Inherits
    /// [`rtz_fp_conversion_enabled`] (`PORT_METAL41_RTZ_FP` / `PORT_METAL41`).
    pub fn library_from_source_with_opts(
        &self,
        name: &str,
        source: &str,
        fast_math: bool,
    ) -> Result<Library, Error> {
        self.library_from_source_with_compile_opts(
            name,
            source,
            SourceCompileOptions {
                fast_math,
                rtz_fp_conversion: rtz_fp_conversion_enabled(),
            },
        )
    }

    /// Compiles an MSL source string with explicit [`SourceCompileOptions`] (fast-math and
    /// Metal 4.1 RTZ narrowing float conversion rounding mode).
    pub fn library_from_source_with_compile_opts(
        &self,
        name: &str,
        source: &str,
        compile_opts: SourceCompileOptions,
    ) -> Result<Library, Error> {
        if LOOSE_UTILITY.get().is_some() && crate::cache::source_compilation_disabled() {
            return Err(Error::Load(format!(
                "{name}: runtime MSL compilation forbidden with prepared utilities"
            )));
        }
        let try_compile = |ver: Option<MTLLanguageVersion>| -> Result<Library, Error> {
            let _permit = self.compile_limiter.acquire();
            retry_on_xpc_interrupt(name, &self.xpc_retry_gate, XPC_RETRY_BACKOFFS_MS, || {
                objc2::rc::autoreleasepool(|_| {
                    let opts = MTLCompileOptions::new();
                    if let Some(v) = ver {
                        opts.setLanguageVersion(v);
                    }
                    if compile_opts.fast_math {
                        opts.setMathMode(MTLMathMode::Fast);
                        opts.setMathFloatingPointFunctions(MTLMathFloatingPointFunctions::Fast);
                    }
                    if compile_opts.rtz_fp_conversion && ver == Some(LANGUAGE_VERSION_4_1) {
                        unsafe {
                            let has_sel: objc2::runtime::Bool = objc2::msg_send![
                                &*opts,
                                respondsToSelector: objc2::sel!(setFloatingPointConversionRoundingMode:)
                            ];
                            if has_sel.as_bool() {
                                let _: () = objc2::msg_send![
                                    &*opts,
                                    setFloatingPointConversionRoundingMode: FP_CONVERSION_ROUNDING_RTZ
                                ];
                            }
                        }
                    }
                    let desc = MTL4LibraryDescriptor::new();
                    desc.setSource(Some(&NSString::from_str(source)));
                    desc.setOptions(Some(&opts));
                    if !name.is_empty() {
                        desc.setName(Some(&NSString::from_str(name)));
                    }
                    let _compile_guard = self.flush_core.compile_lock.read().unwrap();
                    let compiler = self.flush_core.compiler.read().unwrap();
                    guarded(name, || compiler.newLibraryWithDescriptor_error(&desc))
                        .and_then(|r| r.map_err(|e| ns_err(name, &e)))
                })
            })
        };
        static MAX_VER: OnceLock<Option<MTLLanguageVersion>> = OnceLock::new();
        let probed = *MAX_VER.get_or_init(|| {
            let probe_ver = |ver: MTLLanguageVersion| {
                objc2::rc::autoreleasepool(|_| {
                    let opts = MTLCompileOptions::new();
                    opts.setLanguageVersion(ver);
                    let desc = MTL4LibraryDescriptor::new();
                    desc.setSource(Some(&NSString::from_str("kernel void _pf_ver_probe() {}")));
                    desc.setOptions(Some(&opts));
                    let _compile_guard = self.flush_core.compile_lock.read().unwrap();
                    let compiler = self.flush_core.compiler.read().unwrap();
                    guarded("_pf_ver_probe", || compiler.newLibraryWithDescriptor_error(&desc))
                        .is_ok_and(|r| r.is_ok())
                })
            };
            if probe_ver(LANGUAGE_VERSION_4_1) {
                Some(LANGUAGE_VERSION_4_1)
            } else if probe_ver(MTLLanguageVersion(4 << 16)) {
                Some(MTLLanguageVersion(4 << 16))
            } else {
                None
            }
        });
        let pin_40 = std::env::var("PORT_METAL41").ok().is_some_and(|v| {
            let t = v.trim();
            t == "0"
                || t.eq_ignore_ascii_case("false")
                || t.eq_ignore_ascii_case("no")
                || t.eq_ignore_ascii_case("off")
        });
        let ver = if pin_40 && probed == Some(LANGUAGE_VERSION_4_1) {
            Some(MTLLanguageVersion(4 << 16))
        } else {
            probed
        };
        try_compile(ver)
    }

    /// Builds a [`MTLComputePipelineState`] for `function_name` in `lib` through [`MTL4Compiler`]
    /// and the archive cache.
    pub fn compute_pipeline_from_function(
        &self,
        key: Option<u128>,
        lib: &ProtocolObject<dyn MTLLibrary>,
        function_name: &str,
    ) -> Result<ComputePipeline, Error> {
        let fn_desc = MTL4LibraryFunctionDescriptor::new();
        fn_desc.setLibrary(Some(lib));
        fn_desc.setName(Some(&NSString::from_str(function_name)));
        let desc = MTL4ComputePipelineDescriptor::new();
        desc.setComputeFunctionDescriptor(Some(&fn_desc));
        desc.setLabel(Some(&NSString::from_str(function_name)));
        self.compute_pipeline(key, &desc)
    }

    // Check for a contradictory explicit override before consulting an
    // in-memory hit. A driver may ignore Disabled in an instrumented process.
    // Default still needs the returned-state check after compilation.
    fn check_validation_options(&self, desc: &MTL4PipelineDescriptor) -> Result<(), Error> {
        if self.validate_shaders
            && guarded("pipeline options", || desc.options())?
                .is_some_and(|o| o.shaderValidation() == MTLShaderValidation::Disabled)
        {
            self.flush_core.counters.failures.fetch_add(1, Ordering::Relaxed);
            return Err(Error::InvalidInput("shader validation requested but disabled by descriptor".into()));
        }
        Ok(())
    }

    /// `CreateComputePipelineState`. `key` enables in-memory dedup.
    pub fn compute_pipeline(&self, key: Option<u128>, desc: &MTL4ComputePipelineDescriptor) -> Result<ComputePipeline, Error> {
        self.compute_pipeline_with_meta(key, desc).map(|(p, _)| p)
    }

    /// Like [`Self::compute_pipeline`], also returning cache outcome and lookup/wait/compile timing.
    pub fn compute_pipeline_with_meta(
        &self,
        key: Option<u128>,
        desc: &MTL4ComputePipelineDescriptor,
    ) -> Result<(ComputePipeline, CacheBuildMeta), Error> {
        self.check_validation_options(desc)?;
        self.build(
            KIND_COMPUTE,
            key,
            &self.compute,
            &self.in_flight_compute,
            |a| a.newComputePipelineStateWithDescriptor_error(desc),
            |c, o| c.newComputePipelineStateWithDescriptor_compilerTaskOptions_error(desc, o),
            // SAFETY: The returned PSO is live on this Metal 4 device.
            |p| unsafe { p.shaderValidation() },
            "compute pipeline",
        )
    }

    /// `CreateGraphicsPipelineState`. `desc` is a render, mesh or tile pipeline descriptor.
    /// `key` enables in-memory dedup.
    pub fn render_pipeline(&self, key: Option<u128>, desc: &MTL4PipelineDescriptor) -> Result<RenderPipeline, Error> {
        self.render_pipeline_with_meta(key, desc).map(|(p, _)| p)
    }

    /// Like [`Self::render_pipeline`], also returning cache outcome and lookup/wait/compile timing.
    pub fn render_pipeline_with_meta(
        &self,
        key: Option<u128>,
        desc: &MTL4PipelineDescriptor,
    ) -> Result<(RenderPipeline, CacheBuildMeta), Error> {
        self.check_validation_options(desc)?;
        self.build(
            KIND_RENDER,
            key,
            &self.render,
            &self.in_flight_render,
            |a| a.newRenderPipelineStateWithDescriptor_error(desc),
            |c, o| c.newRenderPipelineStateWithDescriptor_compilerTaskOptions_error(desc, o),
            // SAFETY: The returned PSO is live on this Metal 4 device.
            |p| unsafe { p.shaderValidation() },
            "render pipeline",
        )
    }

    fn ensure_bg_flusher(&self) {
        let mut slot = self.bg_thread.lock().unwrap();
        if slot.is_some() {
            return;
        }
        let core = self.flush_core.clone();
        match std::thread::Builder::new()
            .name("port-pso-flush".into())
            .spawn(move || bg_flush_worker(core))
        {
            Ok(h) => *slot = Some(h),
            Err(e) => {
                log::warn!("pso cache: failed to spawn background flush thread: {e}");
            }
        }
    }

    /// Schedules an asynchronous mid-session incremental flush on a background utility
    /// thread so `Present` never blocks on `serializeAsArchiveAndFlushToURL` or
    /// `compile_lock.write()`. Returns immediately in O(1) when the cache is clean
    /// (warm cache) or in compacting mode.
    pub fn flush_incremental_async(&self) {
        let core = &self.flush_core;
        if core.device_dir.is_none()
            || core.is_compacting()
            || !core.dirty.load(Ordering::Acquire)
        {
            return;
        }
        self.ensure_bg_flusher();
        let mut st = core.bg_mu.lock().unwrap();
        if st.shutdown {
            return;
        }
        st.requested = true;
        core.bg_cv.notify_one();
    }

    /// Waits for any in-flight background flush to finish cleanly (preventing torn `tmp-*`
    /// files) and blocks new background flushes for the duration of `f`.
    fn with_bg_flusher_quiesced<R>(&self, f: impl FnOnce() -> R) -> R {
        let core = &self.flush_core;
        {
            let mut st = core.bg_mu.lock().unwrap();
            st.sync_waiters += 1;
            st.requested = false;
            while st.in_flight {
                st = core.bg_cv.wait(st).unwrap();
            }
        }
        struct Release<'a>(&'a FlushCore);
        impl Drop for Release<'_> {
            fn drop(&mut self) {
                let mut st = self.0.bg_mu.lock().unwrap();
                st.sync_waiters = st.sync_waiters.saturating_sub(1);
                self.0.bg_cv.notify_all();
            }
        }
        let _rel = Release(core);
        f()
    }

    /// Flushes newly compiled pipelines mid-session only when at least `min_compiles` cold
    /// compilations have accumulated since the last flush. Never deletes pre-existing
    /// archives during a compacting session (only [`Self::flush`] on shutdown may compact).
    pub fn flush_if_dirty_compiles(&self, min_compiles: u64) -> Result<Option<PathBuf>, Error> {
        if self.flush_core.is_compacting()
            || self.flush_core.compiles_since_flush.load(Ordering::Relaxed) < min_compiles
        {
            return Ok(None);
        }
        self.flush_incremental()
    }

    /// Mid-session flush: persists newly compiled pipelines to a new incremental `s-*.mtl4a`
    /// archive without deleting any existing archives (no-op in compacting mode, so a partial
    /// mid-session flush at the main menu can never wipe level archives on disk).
    pub fn flush_incremental(&self) -> Result<Option<PathBuf>, Error> {
        if self.flush_core.is_compacting() {
            return Ok(None);
        }
        self.with_bg_flusher_quiesced(|| self.flush_core.flush_inner(false, false, false))
    }

    /// Mid-session flush + `MTL4Compiler` recreation: writes any newly compiled pipelines to
    /// disk, then replaces `MTL4Compiler` + `MTL4PipelineDataSetSerializer` inside an
    /// autorelease pool so Apple's internal LLVM/AGX compiler scratch arenas are returned to
    /// XNU immediately (critical during cold level-load PSO bursts on 6 GiB iOS Jetsam).
    pub fn flush_and_reset_compiler(&self) -> Result<Option<PathBuf>, Error> {
        if self.flush_core.is_compacting() {
            return Ok(None);
        }
        self.with_bg_flusher_quiesced(|| self.flush_core.flush_inner(true, false, false))
    }

    /// Like [`Self::flush_and_reset_compiler`], but skips compiler recreation if another
    /// thread already flushed this batch (avoids duplicate resets when multiple workers cross
    /// the batch threshold simultaneously).
    fn flush_and_reset_compiler_if_dirty(&self) -> Result<Option<PathBuf>, Error> {
        if self.flush_core.is_compacting() {
            return Ok(None);
        }
        self.with_bg_flusher_quiesced(|| self.flush_core.flush_inner(true, true, false))
    }

    /// Final flush (called at shutdown / [`Drop`]): drains any in-flight background archive
    /// write so no torn `tmp-*` files remain, durably publishes newly compiled pipelines as a new
    /// archive + `.idx` sidecar, and if this session was compacting, deletes ONLY pre-existing
    /// indexed shards whose verified keys are demonstrably covered by the published replacement.
    pub fn flush(&self) -> Result<Option<PathBuf>, Error> {
        self.with_bg_flusher_quiesced(|| self.flush_core.flush_inner(false, false, true))
    }

    pub fn stats(&self) -> PipelineCacheStats {
        self.flush_core.stats()
    }
}

fn bg_flush_worker(core: Arc<FlushCore>) {
    loop {
        {
            let mut st = core.bg_mu.lock().unwrap();
            while (!st.requested || st.sync_waiters > 0) && !st.shutdown {
                st = core.bg_cv.wait(st).unwrap();
            }
            if st.shutdown {
                st.requested = false;
                st.in_flight = false;
                core.bg_cv.notify_all();
                return;
            }
            st.requested = false;
            st.in_flight = true;
        }
        match core.flush_inner(false, false, false) {
            Ok(Some(p)) => log::info!("pso cache (bg): wrote {}", p.display()),
            Ok(None) => {}
            Err(e) => log::warn!("pso cache (bg): flush failed: {e}"),
        }
        {
            let mut st = core.bg_mu.lock().unwrap();
            st.in_flight = false;
            core.bg_cv.notify_all();
        }
    }
}

impl FlushCore {
    fn is_compacting(&self) -> bool {
        self.compacting.load(Ordering::Acquire)
    }

    #[cfg(test)]
    fn take_fail_point(&self, expected: FlushFailPoint) -> bool {
        let mut slot = self.fail_point.lock().unwrap();
        if *slot == Some(expected) {
            *slot = None;
            true
        } else {
            false
        }
    }

    fn stats(&self) -> PipelineCacheStats {
        let c = &self.counters;
        let g = |a: &AtomicU64| a.load(Ordering::Relaxed);
        PipelineCacheStats {
            memory_hits: g(&c.memory_hits),
            archive_hits: g(&c.archive_hits),
            compiles: g(&c.compiles),
            failures: g(&c.failures),
            archives_loaded: g(&c.archives_loaded),
            archives_written: g(&c.archives_written),
            archives_rejected: g(&c.archives_rejected),
            lookup_nanos: g(&c.lookup_nanos),
            compile_nanos: g(&c.compile_nanos),
        }
    }

    /// Publishes a staged `PendingFlush` (archive + `.idx` + fsync + verification) under `LOCK_EX`.
    /// Returns:
    /// - `Ok(Some((dst, verified_keys)))` when durably published and verified,
    /// - `Ok(None)` when skipped as redundant during compaction because on-disk shards already
    ///   cover every key and <= 1 candidate shard would be retired,
    /// - `Err(e)` when publication failed (leaving `pf` ready for retry and deleting ZERO shards).
    fn publish_staged_archive(
        &self,
        dir: &Path,
        pf: &mut PendingFlush,
        is_compacting: bool,
    ) -> Result<Option<(PathBuf, HashSet<(u8, u128)>)>, Error> {
        if !pf.archive_renamed {
            check_archive_file(&pf.tmp_archive)?;
            #[cfg(test)]
            if self.take_fail_point(FlushFailPoint::SyncStaged) {
                return Err(Error::Io("pso cache: injected staging fsync failure".into()));
            }
            fs_sync::sync_file(&pf.tmp_archive)?;
            if is_compacting {
                objc2::rc::autoreleasepool(|_| {
                    guarded("newArchiveWithURL (staged)", || {
                        self.device.newArchiveWithURL_error(&url(&pf.tmp_archive))
                    })?
                    .map_err(|e| ns_err("newArchiveWithURL (staged)", &e))
                    .map(|_| ())
                })?;
            }
        }

        #[cfg(test)]
        if self.take_fail_point(FlushFailPoint::LockPublication) {
            return Err(Error::Io("pso cache: injected publication lock failure".into()));
        }
        let _ex_lock = fs_sync::lock_exclusive(dir)?;
        if !pf.archive_renamed {
            // Concurrent-writer compaction guard: under `LOCK_EX`, verify we are not about to
            // publish a redundant duplicate archive when another writer already retired the
            // covered shards and every key is already verified present on disk.
            if is_compacting && !pf.has_unkeyed {
                let mut combined = self.published_compaction_keys.lock().unwrap().clone();
                combined.extend(pf.keys.iter().copied());
                let covered_now = self.count_covered_candidates_locked(&combined);
                if covered_now <= 1 {
                    let on_disk_keys = scan_on_disk_verified_keys(dir, None);
                    if !pf.keys.is_empty() && pf.keys.iter().all(|k| on_disk_keys.contains(k)) {
                        // Drop `tmp_guard` to unlink the unused temp archive.
                        drop(pf.tmp_guard.take());
                        return Ok(None);
                    }
                }
            }
            #[cfg(test)]
            if self.take_fail_point(FlushFailPoint::RenameArchive) {
                return Err(Error::Io("pso cache: injected rename archive failure".into()));
            }
            std::fs::rename(&pf.tmp_archive, &pf.dst_archive).map_err(|e| {
                Error::Io(format!("pso cache: rename {}: {e}", pf.dst_archive.display()))
            })?;
            pf.archive_renamed = true;
            if let Some(guard) = pf.tmp_guard.take() {
                guard.disarm();
            }
        }

        #[cfg(test)]
        if self.take_fail_point(FlushFailPoint::WriteIndex) {
            return Err(Error::Io("pso cache: injected write archive index failure".into()));
        }
        write_archive_index_durable(&pf.dst_archive, &pf.keys, pf.has_unkeyed)?;
        fs_sync::sync_dir(dir)?;

        #[cfg(test)]
        if self.take_fail_point(FlushFailPoint::VerifyPublished) {
            return Err(Error::Io("pso cache: injected published archive verification failure".into()));
        }
        let verified = verify_published_archive(
            &self.device,
            &pf.dst_archive,
            &pf.keys,
            pf.has_unkeyed,
            is_compacting,
        )?;
        self.counters.archives_written.fetch_add(1, Ordering::Relaxed);
        Ok(Some((pf.dst_archive.clone(), verified)))
    }

    /// Counts complete shards covered by the prospective replacement, under `LOCK_EX`.
    fn count_covered_candidates_locked(&self, replacement_keys: &HashSet<(u8, u128)>) -> usize {
        self.loaded_shards
            .lock()
            .unwrap()
            .iter()
            .filter(|shard| shard.covered_by(replacement_keys))
            .count()
    }

    /// Under `LOCK_EX`, deletes ONLY pre-opened shards that:
    /// 1. Are not one of the newly published replacement paths,
    /// 2. Have the same complete, nonempty, verified index now as at open, AND
    /// 3. Have 100% of their keys present in `verified_replacement_keys` (proven from durably
    ///    published, verified replacement archive(s) on disk).
    /// Records all remaining uncovered eligible shards in `compaction_state.txt` so subsequent
    /// boots do not repeatedly compact them.
    fn finish_compaction_locked(
        &self,
        dir: &Path,
        published_paths: &[PathBuf],
        verified_replacement_keys: &HashSet<(u8, u128)>,
    ) -> (usize, usize) {
        let mut shards = self.loaded_shards.lock().unwrap();
        let mut deleted_names: HashSet<String> = HashSet::new();
        let mut deferred_names: Vec<String> = Vec::new();
        let mut retained_shards: Vec<LoadedShard> = Vec::with_capacity(shards.len());
        let mut deleted_count = 0usize;
        let mut retained_count = 0usize;

        for shard in shards.drain(..) {
            if published_paths.iter().any(|p| p == &shard.path) {
                retained_shards.push(shard);
                continue;
            }
            if !shard.path.is_file() {
                deleted_names.insert(shard.file_name);
                continue;
            }
            if shard.covered_by(verified_replacement_keys) {
                let _ = std::fs::remove_file(&shard.path);
                let _ = std::fs::remove_file(idx_path(&shard.path));
                deleted_names.insert(shard.file_name);
                deleted_count += 1;
            } else {
                if shard.indexed_keys.is_some() {
                    deferred_names.push(shard.file_name.clone());
                }
                retained_count += 1;
                retained_shards.push(shard);
            }
        }
        *shards = retained_shards;
        drop(shards);

        if let Err(e) = write_compaction_state_locked(dir, &deferred_names, &deleted_names) {
            log::warn!("pso cache: failed to update compaction state: {e}");
        }
        if deleted_count > 0 {
            let _ = fs_sync::sync_dir(dir);
        }
        self.compacting.store(false, Ordering::Release);
        (deleted_count, retained_count)
    }

    fn flush_inner(
        &self,
        reset_compiler: bool,
        reset_only_if_wrote: bool,
        allow_compaction: bool,
    ) -> Result<Option<PathBuf>, Error> {
        let Some(dir) = &self.device_dir else {
            return Ok(None);
        };
        if !reset_compiler
            && !self.dirty.load(Ordering::Acquire)
            && self.pending_flush.lock().unwrap().is_none()
        {
            return Ok(None);
        }
        let _flush_guard = self.flush_lock.lock().unwrap();
        // Metal retains and deduplicates descriptors across script writes. Keep
        // this serializer for the entire export and publish its latest snapshot.
        if let Some(export) = export_dir() {
            let script = {
                let _compile_guard = self.compile_lock.write().unwrap();
                let ser_slot = self.serializer.lock().unwrap();
                if self.dirty.load(Ordering::Acquire) {
                    let ser = ser_slot
                        .as_ref()
                        .ok_or_else(|| Error::Metal("no descriptor serializer".into()))?;
                    let script = guarded("serializeAsPipelinesScript", || {
                        ser.0.serializeAsPipelinesScriptWithError()
                    })?
                    .map_err(|e| ns_err("serializeAsPipelinesScript", &e))?;
                    self.serializer_keys.lock().unwrap().clear();
                    self.serializer_has_unkeyed.store(false, Ordering::Release);
                    self.dirty.store(false, Ordering::Release);
                    self.compiles_since_flush.store(0, Ordering::Relaxed);
                    Some(script)
                } else {
                    None
                }
            };
            if let Some(script) = script {
                let file = export.join("pipelines.mtl4-json");
                crate::cache::write_atomic(&file, &script.to_vec())
                    .map_err(|e| Error::Io(format!("{}: {e}", file.display())))?;
            }
            return Ok(None);
        }
        let is_compacting = self.is_compacting();
        if is_compacting && !allow_compaction {
            return Ok(None);
        }

        let mut wrote: Option<PathBuf> = None;

        // Phase A: Retry any staged publication that previously failed after Metal drained
        // the serializer, so no compiled pipelines are ever lost across retries.
        let staged = self.pending_flush.lock().unwrap().take();
        if let Some(mut pf) = staged {
            match self.publish_staged_archive(dir, &mut pf, is_compacting) {
                Ok(Some((dst, verified_keys))) => {
                    if is_compacting {
                        self.published_compaction_keys.lock().unwrap().extend(verified_keys);
                        self.published_compaction_archives.lock().unwrap().push(dst.clone());
                    }
                    wrote = Some(dst);
                }
                Ok(None) => {}
                Err(e) => {
                    *self.pending_flush.lock().unwrap() = Some(pf);
                    return Err(e);
                }
            }
        }

        // Phase B: Serialize and publish any newly compiled pipelines currently in `serializer`.
        let mut skipped_redundant_compaction = false;
        let phase_b_pf: Option<PendingFlush> = {
            let _compile_guard = self.compile_lock.write().unwrap();
            let ser_slot = self.serializer.lock().unwrap();
            let mut out_pf = None;
            if let Some(ser) = ser_slot.as_ref() {
            if self.dirty.load(Ordering::Acquire) {
                let keys_snapshot: Vec<(u8, u128)> =
                    self.serializer_keys.lock().unwrap().iter().copied().collect();
                let has_unkeyed = self.serializer_has_unkeyed.load(Ordering::Acquire);

                // In compaction mode, avoid writing a redundant duplicate archive when the
                // session compiled zero genuinely new or unkeyed pipelines and would retire
                // at most 1 pre-existing shard (e.g. a short session touching a small slice
                // of existing shards). Retain all shards untouched and defer them so future
                // boots do not re-enter compaction mode on the same uncovered shards.
                if is_compacting
                    && !has_unkeyed
                    && self.published_compaction_archives.lock().unwrap().is_empty()
                {
                    let has_new_key = keys_snapshot
                        .iter()
                        .any(|k| !self.initial_indexed_keys.contains(k));
                    if !has_new_key {
                        let mut combined = self.published_compaction_keys.lock().unwrap().clone();
                        combined.extend(keys_snapshot.iter().copied());
                        let _ex_lock = fs_sync::lock_exclusive(dir)?;
                        let potential_covered = self.count_covered_candidates_locked(&combined);
                        if potential_covered <= 1 {
                            let (_del, retained) = self.finish_compaction_locked(dir, &[], &HashSet::new());
                            self.dirty.store(false, Ordering::Release);
                            self.compiles_since_flush.store(0, Ordering::Relaxed);
                            skipped_redundant_compaction = true;
                            log::info!(
                                "pso cache: compaction skipped redundant archive (keys={}, covered_shards={potential_covered}, new_keys=0; retained & deferred {retained} shard(s))",
                                keys_snapshot.len()
                            );
                        }
                    }
                }

                if !skipped_redundant_compaction && self.dirty.load(Ordering::Acquire) {
                    let pf = objc2::rc::autoreleasepool(|_| -> Result<PendingFlush, Error> {
                        #[cfg(test)]
                        if self.take_fail_point(FlushFailPoint::Serialize) {
                            return Err(Error::Metal("pso cache: injected serialize failure".into()));
                        }
                        static FLUSH_SEQ: AtomicU64 = AtomicU64::new(0);
                        let seq = FLUSH_SEQ.fetch_add(1, Ordering::Relaxed);
                        let stamp = SystemTime::now()
                            .duration_since(UNIX_EPOCH)
                            .map(|d| d.as_nanos())
                            .unwrap_or(0);
                        let name = format!(
                            "{}{stamp:x}-{}-{seq}.{ARCHIVE_EXT}",
                            if is_compacting { "compact-" } else { "s-" },
                            std::process::id()
                        );
                        let tmp_guard = ActiveTmpFile::new(dir.join(tmp_name_for(&name)));
                        let tmp = tmp_guard.path().to_path_buf();
                        let dst = dir.join(&name);
                        let r = guarded("serializeAsArchiveAndFlushToURL", || {
                            ser.0.serializeAsArchiveAndFlushToURL_error(&url(&tmp))
                        })
                        .and_then(|r| r.map_err(|e| ns_err("serializeAsArchiveAndFlushToURL", &e)));
                        if let Err(e) = r {
                            drop(tmp_guard);
                            return Err(e);
                        }
                        // `serializeAsArchiveAndFlushToURL` drains the serializer's captured
                        // dataset. Keep the staged file through every fallible publication step.
                        let drained_keys: Vec<(u8, u128)> = {
                            let mut ks = self.serializer_keys.lock().unwrap();
                            ks.drain().collect()
                        };
                        let drained_unkeyed =
                            self.serializer_has_unkeyed.swap(false, Ordering::AcqRel);
                        self.compiles_since_flush.store(0, Ordering::Relaxed);
                        self.dirty.store(false, Ordering::Release);

                        Ok(PendingFlush {
                            tmp_archive: tmp,
                            dst_archive: dst,
                            keys: drained_keys,
                            has_unkeyed: drained_unkeyed,
                            archive_renamed: false,
                            tmp_guard: Some(tmp_guard),
                        })
                    })?;
                    out_pf = Some(pf);
                }
            }
            }
            out_pf
        };
        if let Some(mut pf) = phase_b_pf {
            match self.publish_staged_archive(dir, &mut pf, is_compacting) {
                        Ok(Some((dst, verified_keys))) => {
                            let written_key_count = verified_keys.len();
                            if is_compacting {
                                self.published_compaction_keys.lock().unwrap().extend(verified_keys);
                                self.published_compaction_archives.lock().unwrap().push(dst.clone());
                            }
                            wrote = Some(dst.clone());
                            let st = self.stats();
                            log::info!(
                                "pso cache: wrote {} (keys={} archive_hits={} memory_hits={} compiles={})",
                                dst.display(),
                                written_key_count,
                                st.archive_hits,
                                st.memory_hits,
                                st.compiles
                            );
                        }
                        Ok(None) => {
                            // Discarded redundant archive under concurrent compaction.
                        }
                        Err(e) => {
                            *self.pending_flush.lock().unwrap() = Some(pf);
                            return Err(e);
                        }
                    }
        }

        // Phase C: If compaction published replacement(s) (or discarded a concurrent redundant
        // staged archive), prune ONLY shards demonstrably covered by the durably published and
        // verified replacement(s) under `LOCK_EX`, and defer remaining uncovered shards.
        if is_compacting && !skipped_redundant_compaction && self.is_compacting() {
            let _ex_lock = fs_sync::lock_exclusive(dir)?;
            let replacement_paths: Vec<PathBuf> =
                self.published_compaction_archives.lock().unwrap().clone();
            let mut verified_keys: HashSet<(u8, u128)> = HashSet::new();
            // Re-verify on disk under `LOCK_EX` that every published replacement archive we
            // rely on for shard coverage is intact and has a valid `.idx` sidecar right now.
            for rp in &replacement_paths {
                if check_archive_file(rp).is_ok() {
                    if let Some(index) = read_archive_index(rp) {
                        verified_keys.extend(index.keys);
                    }
                }
            }
            let (deleted, retained) =
                self.finish_compaction_locked(dir, &replacement_paths, &verified_keys);
            log::info!(
                "pso cache: compaction finished (published={} verified_keys={} deleted_shards={} retained_shards={})",
                replacement_paths.len(),
                verified_keys.len(),
                deleted,
                retained
            );
        }

        if reset_compiler
            && !self.is_compacting()
            && (!reset_only_if_wrote || wrote.is_some())
        {
            objc2::rc::autoreleasepool(|_| {
                let _compile_guard = self.compile_lock.write().unwrap();
                let mut ser_slot = self.serializer.lock().unwrap();
                match create_compiler_and_serializer(&self.device, true) {
                    Ok((new_compiler, new_ser)) => {
                        let mut comp_slot = self.compiler.write().unwrap();
                        let old_compiler = std::mem::replace(&mut *comp_slot, new_compiler);
                        let old_ser = std::mem::replace(&mut *ser_slot, new_ser);
                        self.serializer_keys.lock().unwrap().clear();
                        self.serializer_has_unkeyed.store(false, Ordering::Release);
                        drop(old_compiler);
                        drop(old_ser);
                    }
                    Err(e) => {
                        log::warn!("pso cache: failed to recreate MTL4Compiler after flush: {e}");
                    }
                }
            });
        }
        Ok(wrote)
    }
}

impl Drop for PipelineCache {
    fn drop(&mut self) {
        {
            let mut st = self.flush_core.bg_mu.lock().unwrap();
            st.shutdown = true;
            st.requested = false;
            self.flush_core.bg_cv.notify_all();
        }
        if let Some(h) = self.bg_thread.lock().unwrap().take() {
            let _ = h.join();
        }
        if self.flush_on_drop {
            if let Err(e) = self.flush() {
                log::warn!("pso cache: flush on drop failed: {e}");
            }
        }
        // Release any unrenamed staged temp file cleanly on drop so no stray `tmp-*` remains.
        let _ = self.flush_core.pending_flush.lock().unwrap().take();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use objc2_metal::MTLBuffer;

    #[test]
    fn incremental_flush_never_wipes_archives_and_reset_compiler_succeeds() {
        let Some(dev) = objc2_metal::MTLCreateSystemDefaultDevice() else {
            return;
        };
        if !dev.supportsFamily(objc2_metal::MTLGPUFamily::Metal4) {
            return;
        }
        let dir = std::env::temp_dir().join(format!("pso-cache-reset-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let cfg = PipelineCacheConfig {
            dir: Some(dir.clone()),
            max_archives: 64,
            flush_on_drop: false,
        };
        let cache = PipelineCache::open(&dev, &cfg).expect("open pso cache");
        let lib = cache
            .library_from_source(
                "noop",
                "kernel void k_noop(device uint *out [[buffer(0)]]) { out[0] = 1; }",
            )
            .expect("compile msl");
        let _pso = cache
            .compute_pipeline_from_function(Some(0x1111), &lib, "k_noop")
            .expect("compile pso");
        let first = cache.flush_and_reset_compiler().expect("flush+reset");
        let first_path = first.expect("expected archive written before compiler reset");
        // Compiling a second pipeline after resetting MTL4Compiler must still work cleanly.
        let _pso2 = cache
            .compute_pipeline_from_function(Some(0x2222), &lib, "k_noop")
            .expect("compile pso after reset");
        let second = cache.flush_incremental().expect("incremental flush");
        let second_path = second.expect("expected second incremental archive");
        drop(cache);

        // Re-open in compacting mode (2 archives > max_archives=1): mid-session incremental
        // flushes MUST NOT delete pre-existing archives on disk.
        let compact_cfg = PipelineCacheConfig {
            dir: Some(dir.clone()),
            max_archives: 1,
            flush_on_drop: false,
        };
        let compact_cache = PipelineCache::open(&dev, &compact_cfg).expect("open compacting cache");
        assert!(compact_cache.is_compacting());
        let lib2 = compact_cache
            .library_from_source(
                "noop2",
                "kernel void k_noop2(device uint *out [[buffer(0)]]) { out[0] = 2; }",
            )
            .expect("compile msl2");
        let _pso3 = compact_cache
            .compute_pipeline_from_function(Some(0x3333), &lib2, "k_noop2")
            .expect("compile pso in compacting mode");
        assert!(compact_cache.flush_incremental().expect("incremental in compact").is_none());
        assert!(compact_cache.flush_if_dirty_compiles(1).expect("burst in compact").is_none());
        assert!(first_path.exists(), "mid-session flush must never delete first archive");
        assert!(second_path.exists(), "mid-session flush must never delete second archive");
        drop(compact_cache);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn metal41_rtz_fp_conversion_option_saturates_f16_overflow() {
        use objc2_metal::{
            MTLCommandBuffer, MTLCommandEncoder, MTLCommandQueue, MTLComputeCommandEncoder,
            MTLResourceOptions, MTLSize,
        };
        let Some(dev) = objc2_metal::MTLCreateSystemDefaultDevice() else {
            return;
        };
        if !dev.supportsFamily(objc2_metal::MTLGPUFamily::Metal4) {
            return;
        }
        // Only assert RTZ rounding behavior when macOS 27+ exposes the selector.
        let probe_opts = MTLCompileOptions::new();
        let has_rtz: objc2::runtime::Bool = unsafe {
            objc2::msg_send![
                &*probe_opts,
                respondsToSelector: objc2::sel!(setFloatingPointConversionRoundingMode:)
            ]
        };
        if !has_rtz.as_bool() {
            return;
        }
        let cfg = PipelineCacheConfig { dir: None, max_archives: 8, flush_on_drop: false };
        let cache = PipelineCache::open(&dev, &cfg).expect("open memory-only pso cache");
        let src = r#"
#include <metal_stdlib>
using namespace metal;
kernel void cvt_f16(device const float* inp [[buffer(0)]], device half* outp [[buffer(1)]], uint i [[thread_position_in_grid]]) {
    outp[i] = half(inp[i]);
}
"#;
        let run = |rtz: bool| -> [u16; 4] {
            let lib = cache
                .library_from_source_with_compile_opts(
                    if rtz { "cvt_rtz" } else { "cvt_rtne" },
                    src,
                    SourceCompileOptions { fast_math: false, rtz_fp_conversion: rtz },
                )
                .expect("compile msl4.1 cvt");
            let pso = cache
                .compute_pipeline_from_function(None, &lib, "cvt_f16")
                .expect("build pso");
            let in_buf = dev
                .newBufferWithLength_options(16, MTLResourceOptions::StorageModeShared)
                .unwrap();
            let out_buf = dev
                .newBufferWithLength_options(8, MTLResourceOptions::StorageModeShared)
                .unwrap();
            let vals: [f32; 4] = [70000.0, 65520.0, 65504.0, 1.0];
            unsafe {
                std::ptr::copy_nonoverlapping(
                    vals.as_ptr(),
                    in_buf.contents().as_ptr() as *mut f32,
                    4,
                );
            }
            let cq = dev.newCommandQueue().unwrap();
            let cb = cq.commandBuffer().unwrap();
            let ce = cb.computeCommandEncoder().unwrap();
            ce.setComputePipelineState(&pso);
            unsafe {
                ce.setBuffer_offset_atIndex(Some(&in_buf), 0, 0);
                ce.setBuffer_offset_atIndex(Some(&out_buf), 0, 1);
            }
            ce.dispatchThreads_threadsPerThreadgroup(
                MTLSize { width: 4, height: 1, depth: 1 },
                MTLSize { width: 4, height: 1, depth: 1 },
            );
            ce.endEncoding();
            cb.commit();
            cb.waitUntilCompleted();
            unsafe { *(out_buf.contents().as_ptr() as *const [u16; 4]) }
        };
        let rtne = run(false);
        let rtz = run(true);
        assert_eq!(rtne[0], 0x7c00, "RTNE 70000.0f -> +Inf");
        assert_eq!(rtne[1], 0x7c00, "RTNE 65520.0f -> +Inf");
        assert_eq!(rtz[0], 0x7bff, "Metal 4.1 RTZ 70000.0f -> 65504.0");
        assert_eq!(rtz[1], 0x7bff, "Metal 4.1 RTZ 65520.0f -> 65504.0");
        assert_eq!(rtz[2], 0x7bff, "65504.0f -> 65504.0");
        assert_eq!(rtz[3], 0x3c00, "1.0f -> 1.0");
    }

    #[test]
    fn key_to_archive_index_avoids_linear_probing_on_hits_and_misses() {
        let Some(dev) = objc2_metal::MTLCreateSystemDefaultDevice() else {
            return;
        };
        if !dev.supportsFamily(objc2_metal::MTLGPUFamily::Metal4) {
            return;
        }
        let dir = std::env::temp_dir().join(format!("pso-cache-idx-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let cfg = PipelineCacheConfig {
            dir: Some(dir.clone()),
            max_archives: 64,
            flush_on_drop: false,
        };

        // Write 4 separate archives, each holding one unique compute shader key.
        let sources = [
            ("k0", "kernel void k0(device uint *o [[buffer(0)]]) { o[0] = 10; }"),
            ("k1", "kernel void k1(device uint *o [[buffer(0)]]) { o[0] = 20; }"),
            ("k2", "kernel void k2(device uint *o [[buffer(0)]]) { o[0] = 30; }"),
            ("k3", "kernel void k3(device uint *o [[buffer(0)]]) { o[0] = 40; }"),
        ];
        {
            let cache = PipelineCache::open(&dev, &cfg).expect("open cold cache");
            for (i, (name, src)) in sources.iter().enumerate() {
                let lib = cache.library_from_source(name, src).expect("compile msl");
                let _pso = cache
                    .compute_pipeline_from_function(Some(0xA000 + i as u128), &lib, name)
                    .expect("compile pso");
                let arch = cache
                    .flush_and_reset_compiler()
                    .expect("flush+reset")
                    .expect("archive written");
                assert!(idx_path(&arch).is_file(), "sidecar .idx must be written alongside archive");
            }
        }

        // Re-open warm cache: all 4 archives must be indexed.
        let warm = PipelineCache::open(&dev, &cfg).expect("open warm cache");
        assert_eq!(warm.stats().archives_loaded, 4);
        assert!(warm.unindexed_archives.is_empty(), "all 4 archives must be indexed");

        // Hit key in the LAST archive (#3): must do exactly 1 archive probe (O(1)), not 4.
        let lib3 = warm.library_from_source("k3", sources[3].1).expect("msl k3");
        let _pso3 = warm
            .compute_pipeline_from_function(Some(0xA003), &lib3, "k3")
            .expect("hit k3");
        assert_eq!(warm.stats().archive_hits, 1);
        assert_eq!(warm.stats().compiles, 0);
        assert_eq!(warm.archive_probes(), 1, "indexed hit must probe only its owning archive");

        // Miss on a brand-new key: must perform 0 archive probes (zero linear probing!).
        let probes_before_miss = warm.archive_probes();
        let lib_miss = warm
            .library_from_source("k_miss", "kernel void k_miss(device uint *o [[buffer(0)]]) { o[0] = 99; }")
            .expect("msl miss");
        let _pso_miss = warm
            .compute_pipeline_from_function(Some(0xBEEF), &lib_miss, "k_miss")
            .expect("compile miss");
        assert_eq!(warm.stats().compiles, 1);
        assert_eq!(
            warm.archive_probes(),
            probes_before_miss,
            "indexed miss must NOT linearly probe any MTL4Archive"
        );

        drop(warm);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn in_flight_compile_deduplication_coalesces_concurrent_same_key_requests() {
        let Some(dev) = objc2_metal::MTLCreateSystemDefaultDevice() else {
            return;
        };
        if !dev.supportsFamily(objc2_metal::MTLGPUFamily::Metal4) {
            return;
        }
        let cfg = PipelineCacheConfig { dir: None, max_archives: 8, flush_on_drop: false };
        let cache = Arc::new(PipelineCache::open(&dev, &cfg).expect("open memory cache"));
        let lib = cache
            .library_from_source(
                "dedup",
                "kernel void k_dedup(device uint *o [[buffer(0)]], uint i [[thread_position_in_grid]]) { o[i] = i * 7 + 3; }",
            )
            .expect("compile msl");

        let threads = 6usize;
        let barrier = Arc::new(std::sync::Barrier::new(threads));
        std::thread::scope(|scope| {
            for _ in 0..threads {
                let c = cache.clone();
                let b = barrier.clone();
                let l = lib.clone();
                scope.spawn(move || {
                    b.wait();
                    let _pso = c
                        .compute_pipeline_from_function(Some(0xDEAD_C0DE), &l, "k_dedup")
                        .expect("dedup compile");
                });
            }
        });
        let st = cache.stats();
        assert_eq!(st.compiles, 1, "concurrent same-key compiles must coalesce to 1 compile: {st:?}");
        assert_eq!(st.memory_hits, (threads - 1) as u64, "remaining threads must hit memo: {st:?}");
    }

    #[test]
    fn background_async_flush_coordinates_cleanly_with_final_flush_and_leaves_no_tmp_files() {
        let Some(dev) = objc2_metal::MTLCreateSystemDefaultDevice() else {
            return;
        };
        if !dev.supportsFamily(objc2_metal::MTLGPUFamily::Metal4) {
            return;
        }
        let dir = std::env::temp_dir().join(format!("pso-cache-bg-flush-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let cfg = PipelineCacheConfig {
            dir: Some(dir.clone()),
            max_archives: 64,
            flush_on_drop: true,
        };
        let dev_dir;
        {
            let cache = PipelineCache::open(&dev, &cfg).expect("open bg cache");
            dev_dir = cache.dir().expect("device dir").to_path_buf();
            // Clean cache async flush must be an immediate no-op without spawning/writing.
            cache.flush_incremental_async();
            assert_eq!(cache.stats().archives_written, 0);

            let lib1 = cache
                .library_from_source("bg1", "kernel void k_bg1(device uint *o [[buffer(0)]]) { o[0] = 1; }")
                .expect("msl1");
            let _p1 = cache
                .compute_pipeline_from_function(Some(0xB1), &lib1, "k_bg1")
                .expect("pso1");
            // Kick off background flush, immediately compile another PSO and run ExitProcess final flush().
            cache.flush_incremental_async();
            let lib2 = cache
                .library_from_source("bg2", "kernel void k_bg2(device uint *o [[buffer(0)]]) { o[0] = 2; }")
                .expect("msl2");
            let _p2 = cache
                .compute_pipeline_from_function(Some(0xB2), &lib2, "k_bg2")
                .expect("pso2");
            let _ = cache.flush().expect("final flush");
            assert!(cache.stats().archives_written >= 1);
        }

        // Verify zero leftover `tmp-*` files exist after shutdown.
        for entry in std::fs::read_dir(&dev_dir).expect("read dev dir").flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            assert!(!name.starts_with(TMP_PREFIX), "leftover temp file after flush: {name}");
        }

        // Re-open warm cache and confirm BOTH pipelines hit archives with 0 compiles.
        let warm = PipelineCache::open(&dev, &cfg).expect("reopen warm cache");
        let lib1 = warm
            .library_from_source("bg1", "kernel void k_bg1(device uint *o [[buffer(0)]]) { o[0] = 1; }")
            .expect("msl1");
        let lib2 = warm
            .library_from_source("bg2", "kernel void k_bg2(device uint *o [[buffer(0)]]) { o[0] = 2; }")
            .expect("msl2");
        let _p1 = warm.compute_pipeline_from_function(Some(0xB1), &lib1, "k_bg1").expect("hit1");
        let _p2 = warm.compute_pipeline_from_function(Some(0xB2), &lib2, "k_bg2").expect("hit2");
        let st = warm.stats();
        assert_eq!((st.archive_hits, st.compiles), (2, 0), "{st:?}");
        drop(warm);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn archive_only_mode_and_prewarmed_manifest_ledger_work_across_reopen() {
        let Some(dev) = objc2_metal::MTLCreateSystemDefaultDevice() else {
            return;
        };
        if !dev.supportsFamily(objc2_metal::MTLGPUFamily::Metal4) {
            return;
        }
        let dir = std::env::temp_dir().join(format!("pso-cache-archonly-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let cfg = PipelineCacheConfig {
            dir: Some(dir.clone()),
            max_archives: 64,
            flush_on_drop: false,
        };
        let digest = 0x0123_4567_89ab_cdef_fedc_ba98_7654_3210u128;
        {
            let cold = PipelineCache::open(&dev, &cfg).expect("open cold");
            assert!(!cold.is_manifest_prewarmed(digest));
            let lib = cold
                .library_from_source("ao1", "kernel void k_ao1(device uint *o [[buffer(0)]]) { o[0] = 7; }")
                .expect("msl");
            let _ = cold
                .compute_pipeline_from_function(Some(0xA01), &lib, "k_ao1")
                .expect("compile");
            let _ = cold.flush().expect("flush").expect("archive written");
            cold.mark_manifest_prewarmed(digest).expect("mark ledger");
            assert!(cold.is_manifest_prewarmed(digest));
        }

        let summary = inspect_device_cache(&dir, &dev);
        assert_eq!(summary.archive_files, 1);
        assert_eq!(summary.indexed_keys, 1);
        assert_eq!(summary.prewarmed_manifest_digests, vec![digest]);

        let warm = PipelineCache::open(&dev, &cfg).expect("reopen warm");
        assert!(warm.is_manifest_prewarmed(digest));
        assert_eq!(warm.loaded_archive_count(), 1);
        assert_eq!(warm.indexed_key_count(), 1);
        assert!(warm.has_indexed_compute_key(0xA01));

        let lib_hit = warm
            .library_from_source("ao1", "kernel void k_ao1(device uint *o [[buffer(0)]]) { o[0] = 7; }")
            .expect("msl hit");
        let lib_miss = warm
            .library_from_source("ao2", "kernel void k_ao2(device uint *o [[buffer(0)]]) { o[0] = 8; }")
            .expect("msl miss");

        // Archive-only hit succeeds without compiling.
        let hit = run_archive_only(|| warm.compute_pipeline_from_function(Some(0xA01), &lib_hit, "k_ao1"));
        assert!(hit.is_ok(), "expected archive-only hit: {hit:?}");

        // Archive-only miss errors cleanly without compiling, failing, or dirtying cache.
        let miss = run_archive_only(|| warm.compute_pipeline_from_function(Some(0xA02), &lib_miss, "k_ao2"));
        assert!(miss.is_err(), "expected archive-only miss");
        let st = warm.stats();
        assert_eq!((st.archive_hits, st.compiles, st.failures), (1, 0, 0), "{st:?}");
        assert!(warm.flush().expect("flush clean").is_none(), "archive-only miss must not dirty cache");

        drop(warm);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn xpc_interrupt_retry_recovers_on_transient_disconnect_and_bounds_attempts() {
        let xpc_err = || {
            Error::Metal(
                "compute pipeline: Compilation failed due to an interrupted connection: XPC_ERROR_CONNECTION_INTERRUPTED. This error occurred after multiple retries.".into(),
            )
        };
        assert!(is_transient_xpc_interrupt(&xpc_err()));
        assert!(!is_transient_xpc_interrupt(&Error::Metal("compute pipeline: syntax error".into())));
        assert!(!is_transient_xpc_interrupt(&Error::Metal(
            "compute pipeline: Objective-C exception: interrupted connection".into()
        )));
        assert!(!is_transient_xpc_interrupt(&Error::Io("XPC_ERROR_CONNECTION_INTERRUPTED".into())));

        let gate = RwLock::new(());

        // 1) Recovers when a transient XPC disconnect clears on retry.
        let mut calls = 0usize;
        let ok = retry_on_xpc_interrupt("test", &gate, &[0, 0], || {
            calls += 1;
            if calls < 3 {
                Err(xpc_err())
            } else {
                Ok(42u32)
            }
        });
        assert_eq!(ok.unwrap(), 42);
        assert_eq!(calls, 3);

        // 2) Bounds retries when the XPC disconnect persists.
        let mut calls = 0usize;
        let err = retry_on_xpc_interrupt::<u32>("test", &gate, &[0, 0], || {
            calls += 1;
            Err(xpc_err())
        });
        assert!(err.is_err());
        assert_eq!(calls, 3, "1 initial attempt + 2 bounded retries");

        // 3) Does not retry non-XPC compiler errors.
        let mut calls = 0usize;
        let err = retry_on_xpc_interrupt::<u32>("test", &gate, &[0, 0], || {
            calls += 1;
            Err(Error::Metal("compute pipeline: invalid shader".into()))
        });
        assert!(err.is_err());
        assert_eq!(calls, 1, "non-transient compiler errors must fail immediately");

        // 4) Serialized retry isolation: concurrent sibling threads hitting XPC disconnect
        //    must execute their retries strictly one at a time so one crashing shader
        //    cannot kill sibling retries in lockstep.
        let shared_gate = Arc::new(RwLock::new(()));
        let start_barrier = Arc::new(std::sync::Barrier::new(4));
        let in_retry = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let max_retry_concurrency = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        std::thread::scope(|scope| {
            for idx in 0..4usize {
                let g = shared_gate.clone();
                let b = start_barrier.clone();
                let active = in_retry.clone();
                let max_c = max_retry_concurrency.clone();
                scope.spawn(move || {
                    let mut attempt = 0usize;
                    let r = retry_on_xpc_interrupt("concurrent", &g, &[0, 0], || {
                        attempt += 1;
                        if attempt == 1 {
                            b.wait();
                            return Err(xpc_err());
                        }
                        let cur = active.fetch_add(1, Ordering::SeqCst) + 1;
                        max_c.fetch_max(cur, Ordering::SeqCst);
                        std::thread::sleep(Duration::from_millis(5));
                        active.fetch_sub(1, Ordering::SeqCst);
                        if idx == 0 {
                            // Simulate one persistently crashing shader.
                            Err(xpc_err())
                        } else {
                            Ok(idx)
                        }
                    });
                    if idx == 0 {
                        assert!(r.is_err());
                    } else {
                        assert_eq!(r.unwrap(), idx);
                    }
                });
            }
        });
        assert_eq!(
            max_retry_concurrency.load(Ordering::SeqCst),
            1,
            "XPC disconnect retries must run strictly one at a time"
        );
    }

    #[test]
    fn lossless_compaction_preserves_prewarmed_ledger_while_corrupt_archive_invalidates_it() {
        let Some(dev) = objc2_metal::MTLCreateSystemDefaultDevice() else {
            return;
        };
        if !dev.supportsFamily(objc2_metal::MTLGPUFamily::Metal4) {
            return;
        }
        let dir = std::env::temp_dir().join(format!(
            "dxil_pso_compact_ledger_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);

        let cfg = PipelineCacheConfig {
            dir: Some(dir.clone()),
            max_archives: 16,
            flush_on_drop: false,
        };
        let digest = 0x1111_2222_3333_4444_5555_6666_7777_8888u128;
        let cache = PipelineCache::open(&dev, &cfg).expect("open cache");
        let lib1 = cache
            .library_from_source(
                "cl1",
                "kernel void k_cl1(device uint *out [[buffer(0)]]) { out[0] = 1; }",
            )
            .unwrap();
        let _p1 = cache.compute_pipeline_from_function(Some(0xc1), &lib1, "k_cl1").unwrap();
        assert!(cache.flush_incremental().unwrap().is_some());
        let lib2 = cache
            .library_from_source(
                "cl2",
                "kernel void k_cl2(device uint *out [[buffer(0)]]) { out[0] = 2; }",
            )
            .unwrap();
        let _p2 = cache.compute_pipeline_from_function(Some(0xc2), &lib2, "k_cl2").unwrap();
        assert!(cache.flush_incremental().unwrap().is_some());
        let dev_dir = cache.dir().unwrap().to_path_buf();
        let ledger = dev_dir.join(PREWARMED_MANIFESTS_FILE);
        std::fs::create_dir(&ledger).unwrap();
        assert!(cache.mark_manifest_prewarmed(digest).is_err());
        assert!(!cache.is_manifest_prewarmed(digest));
        std::fs::remove_dir(ledger).unwrap();
        cache.mark_manifest_prewarmed(digest).unwrap();
        assert!(cache.is_manifest_prewarmed(digest));
        drop(cache);

        // Reopen in compacting mode (2 archives > max_archives=1) and compile only 0xc3.
        // Because 0xc1 and 0xc2 are uncovered, they MUST be retained (zero eviction), so the
        // prewarmed-manifest ledger stays valid.
        let compact_cfg = PipelineCacheConfig {
            dir: Some(dir.clone()),
            max_archives: 1,
            flush_on_drop: false,
        };
        let compact = PipelineCache::open(&dev, &compact_cfg).expect("open compacting");
        assert!(compact.is_compacting());
        assert!(compact.is_manifest_prewarmed(digest));
        let lib3 = compact
            .library_from_source(
                "cl3",
                "kernel void k_cl3(device uint *out [[buffer(0)]]) { out[0] = 3; }",
            )
            .unwrap();
        let _p3 = compact.compute_pipeline_from_function(Some(0xc3), &lib3, "k_cl3").unwrap();
        assert!(compact.flush().unwrap().is_some());
        assert!(
            compact.is_manifest_prewarmed(digest),
            "lossless compaction that retains uncovered shards must preserve prewarmed ledger"
        );
        drop(compact);

        // Reopen: all 3 keys (0xc1, 0xc2, 0xc3) hit strictly from archives, ledger intact,
        // and deferred uncovered shards do not re-trigger compaction at max_archives=1.
        let reopened = PipelineCache::open(&dev, &compact_cfg).expect("reopen after compaction");
        assert!(!reopened.is_compacting(), "deferred uncovered shards must not re-compact");
        assert!(reopened.is_manifest_prewarmed(digest));
        assert!(reopened.has_indexed_compute_key(0xc1));
        assert!(reopened.has_indexed_compute_key(0xc2));
        assert!(reopened.has_indexed_compute_key(0xc3));
        drop(reopened);

        // Corrupting an archive on disk causes `open()` to reject it AND clear the prewarmed
        // ledger so selective repair can recover the lost pipelines.
        std::fs::write(dev_dir.join("zz-corrupt-ledger.mtl4a"), b"corrupt").unwrap();
        let after_corrupt = PipelineCache::open(&dev, &cfg).expect("reopen after corrupt archive");
        assert_eq!(after_corrupt.stats().archives_rejected, 1);
        assert!(
            !after_corrupt.is_manifest_prewarmed(digest),
            "rejecting a corrupt archive must invalidate prewarmed_manifests.txt"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn test_msl_kernel(name: &str, val: u32) -> String {
        format!("kernel void {name}(device uint *out [[buffer(0)]]) {{ out[0] = {val}; }}")
    }

    fn list_archives(dev_dir: &Path) -> Vec<PathBuf> {
        let mut out: Vec<PathBuf> = std::fs::read_dir(dev_dir)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.is_file()
                    && !p.file_name().unwrap().to_string_lossy().starts_with(TMP_PREFIX)
                    && p.extension().and_then(|e| e.to_str()) == Some(ARCHIVE_EXT)
            })
            .collect();
        out.sort();
        out
    }

    #[test]
    fn compaction_retains_uncovered_shards_and_avoids_repeat_compaction_across_boots() {
        let Some(dev) = objc2_metal::MTLCreateSystemDefaultDevice() else {
            return;
        };
        if !dev.supportsFamily(objc2_metal::MTLGPUFamily::Metal4) {
            return;
        }
        let dir = std::env::temp_dir().join(format!(
            "dxil_pso_retain_defer_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let cfg_norm = PipelineCacheConfig {
            dir: Some(dir.clone()),
            max_archives: 64,
            flush_on_drop: false,
        };

        // Seed 3 shards: S_A1={kA1}, S_A2={kA2}, S_B={kB1, kB2}.
        let seed = PipelineCache::open(&dev, &cfg_norm).unwrap();
        let dev_dir = seed.dir().unwrap().to_path_buf();
        let la1 = seed.library_from_source("ra1", &test_msl_kernel("k_ra1", 11)).unwrap();
        let _ = seed.compute_pipeline_from_function(Some(0xA1), &la1, "k_ra1").unwrap();
        let s_a1 = seed.flush_incremental().unwrap().unwrap();
        let la2 = seed.library_from_source("ra2", &test_msl_kernel("k_ra2", 12)).unwrap();
        let _ = seed.compute_pipeline_from_function(Some(0xA2), &la2, "k_ra2").unwrap();
        let s_a2 = seed.flush_incremental().unwrap().unwrap();
        let lb1 = seed.library_from_source("rb1", &test_msl_kernel("k_rb1", 21)).unwrap();
        let lb2 = seed.library_from_source("rb2", &test_msl_kernel("k_rb2", 22)).unwrap();
        let _ = seed.compute_pipeline_from_function(Some(0xB1), &lb1, "k_rb1").unwrap();
        let _ = seed.compute_pipeline_from_function(Some(0xB2), &lb2, "k_rb2").unwrap();
        let s_b = seed.flush_incremental().unwrap().unwrap();
        drop(seed);
        assert_eq!(list_archives(&dev_dir).len(), 3);

        // Short partial session (max_archives=1): touches only kB1 (partial slice of S_B) and
        // 0 new keys -> covers 0 shards -> skips redundant archive write, retains all 3 shards,
        // and defers them so the next boot does not re-compact.
        let cfg_compact1 = PipelineCacheConfig {
            dir: Some(dir.clone()),
            max_archives: 1,
            flush_on_drop: false,
        };
        let partial = PipelineCache::open(&dev, &cfg_compact1).unwrap();
        assert!(partial.is_compacting());
        let lb1 = partial.library_from_source("rb1", &test_msl_kernel("k_rb1", 21)).unwrap();
        let _ = partial.compute_pipeline_from_function(Some(0xB1), &lb1, "k_rb1").unwrap();
        assert!(
            partial.flush().unwrap().is_none(),
            "partial compaction with 0 covered shards and 0 new keys must skip redundant write"
        );
        assert!(!partial.is_compacting());
        drop(partial);
        assert!(s_a1.is_file() && s_a2.is_file() && s_b.is_file());
        assert_eq!(list_archives(&dev_dir).len(), 3);

        // Second boot at the SAME max_archives=1 must NOT re-enter compaction mode!
        let boot2 = PipelineCache::open(&dev, &cfg_compact1).unwrap();
        assert!(!boot2.is_compacting(), "second boot must not repeatedly compact deferred shards");
        assert_eq!(boot2.loaded_archive_count(), 3);
        let lb2 = boot2.library_from_source("rb2", &test_msl_kernel("k_rb2", 22)).unwrap();
        let hit_b2 = run_archive_only(|| {
            boot2.compute_pipeline_from_function(Some(0xB2), &lb2, "k_rb2")
        });
        assert!(hit_b2.is_ok(), "uncovered B key must hit strictly from retained shard");
        assert_eq!(boot2.stats().compiles, 0);

        // Now accumulate 2 brand-new non-deferred shards (kC1, kC2) -> exceeds max_archives=1.
        let lc1 = boot2.library_from_source("rc1", &test_msl_kernel("k_rc1", 31)).unwrap();
        let _ = boot2.compute_pipeline_from_function(Some(0xC1), &lc1, "k_rc1").unwrap();
        let s_c1 = boot2.flush_incremental().unwrap().unwrap();
        let lc2 = boot2.library_from_source("rc2", &test_msl_kernel("k_rc2", 32)).unwrap();
        let _ = boot2.compute_pipeline_from_function(Some(0xC2), &lc2, "k_rc2").unwrap();
        let s_c2 = boot2.flush_incremental().unwrap().unwrap();
        drop(boot2);

        // Third boot at max_archives=1: 2 new non-deferred shards trigger compaction. Touching
        // kC1 + kC2 + kA1 + kA2 collapses S_C1, S_C2, S_A1, S_A2 into ONE replacement while
        // still retaining uncovered S_B!
        let boot3 = PipelineCache::open(&dev, &cfg_compact1).unwrap();
        assert!(boot3.is_compacting(), "new non-deferred shards > max_archives must trigger compaction");
        for (k, n, v) in [(0xA1, "k_ra1", 11), (0xA2, "k_ra2", 12), (0xC1, "k_rc1", 31), (0xC2, "k_rc2", 32)] {
            let l = boot3.library_from_source(n, &test_msl_kernel(n, v)).unwrap();
            let _ = boot3.compute_pipeline_from_function(Some(k), &l, n).unwrap();
        }
        let replacement = boot3.flush().unwrap().expect("compaction covering 4 shards must publish");
        drop(boot3);

        assert!(replacement.is_file() && idx_path(&replacement).is_file());
        assert!(!s_a1.exists() && !s_a2.exists() && !s_c1.exists() && !s_c2.exists());
        assert!(s_b.is_file() && idx_path(&s_b).is_file(), "uncovered S_B must survive");
        assert_eq!(list_archives(&dev_dir).len(), 2);

        // Fresh strict archive-only verification of ALL 6 keys (A, B, C).
        let verify = PipelineCache::open(&dev, &cfg_compact1).unwrap();
        assert!(!verify.is_compacting(), "1 non-deferred replacement + 1 deferred S_B must not re-compact");
        for (k, n, v) in [
            (0xA1, "k_ra1", 11),
            (0xA2, "k_ra2", 12),
            (0xB1, "k_rb1", 21),
            (0xB2, "k_rb2", 22),
            (0xC1, "k_rc1", 31),
            (0xC2, "k_rc2", 32),
        ] {
            let l = verify.library_from_source(n, &test_msl_kernel(n, v)).unwrap();
            run_archive_only(|| verify.compute_pipeline_from_function(Some(k), &l, n))
                .unwrap_or_else(|e| panic!("strict hit failed for {n}: {e}"));
        }
        assert_eq!((verify.stats().archive_hits, verify.stats().compiles), (6, 0));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn failed_publication_preserves_all_shards_and_supports_clean_retry() {
        let Some(dev) = objc2_metal::MTLCreateSystemDefaultDevice() else {
            return;
        };
        if !dev.supportsFamily(objc2_metal::MTLGPUFamily::Metal4) {
            return;
        }
        for fp in [
            FlushFailPoint::Serialize,
            FlushFailPoint::SyncStaged,
            FlushFailPoint::LockPublication,
            FlushFailPoint::RenameArchive,
            FlushFailPoint::WriteIndex,
            FlushFailPoint::VerifyPublished,
        ] {
            let dir = std::env::temp_dir().join(format!(
                "dxil_pso_failpoint_{fp:?}_{}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&dir);
            let cfg_norm = PipelineCacheConfig {
                dir: Some(dir.clone()),
                max_archives: 64,
                flush_on_drop: false,
            };

            // Seed 3 shards: S_A1={kA1}, S_A2={kA2}, S_B={kB1}.
            let seed = PipelineCache::open(&dev, &cfg_norm).unwrap();
            let dev_dir = seed.dir().unwrap().to_path_buf();
            let la1 = seed.library_from_source("fa1", &test_msl_kernel("k_fa1", 1)).unwrap();
            let _ = seed.compute_pipeline_from_function(Some(0xF1), &la1, "k_fa1").unwrap();
            let s_a1 = seed.flush_incremental().unwrap().unwrap();
            let la2 = seed.library_from_source("fa2", &test_msl_kernel("k_fa2", 2)).unwrap();
            let _ = seed.compute_pipeline_from_function(Some(0xF2), &la2, "k_fa2").unwrap();
            let s_a2 = seed.flush_incremental().unwrap().unwrap();
            let lb1 = seed.library_from_source("fb1", &test_msl_kernel("k_fb1", 3)).unwrap();
            let _ = seed.compute_pipeline_from_function(Some(0xF3), &lb1, "k_fb1").unwrap();
            let s_b = seed.flush_incremental().unwrap().unwrap();
            drop(seed);

            // Compact with only A1+A2 (covers S_A1 and S_A2, NOT S_B) and inject failure.
            let cfg_compact = PipelineCacheConfig {
                dir: Some(dir.clone()),
                max_archives: 1,
                flush_on_drop: false,
            };
            let compact = PipelineCache::open(&dev, &cfg_compact).unwrap();
            assert!(compact.is_compacting());
            let la1 = compact.library_from_source("fa1", &test_msl_kernel("k_fa1", 1)).unwrap();
            let la2 = compact.library_from_source("fa2", &test_msl_kernel("k_fa2", 2)).unwrap();
            let _ = compact.compute_pipeline_from_function(Some(0xF1), &la1, "k_fa1").unwrap();
            let _ = compact.compute_pipeline_from_function(Some(0xF2), &la2, "k_fa2").unwrap();

            compact.set_flush_fail_point(Some(fp));
            let err = compact.flush().expect_err("injected fail point must fail flush");
            assert!(!err.to_string().is_empty());
            if matches!(fp, FlushFailPoint::SyncStaged | FlushFailPoint::LockPublication) {
                compact.set_flush_fail_point(Some(fp));
                compact.flush().expect_err("a failed retry must also retain the staged file");
            }
            // ZERO pre-existing shards may be deleted on ANY publication failure!
            assert!(s_a1.is_file() && idx_path(&s_a1).is_file(), "{fp:?}: S_A1 deleted on failure");
            assert!(s_a2.is_file() && idx_path(&s_a2).is_file(), "{fp:?}: S_A2 deleted on failure");
            assert!(s_b.is_file() && idx_path(&s_b).is_file(), "{fp:?}: S_B deleted on failure");
            assert!(compact.is_compacting(), "{fp:?}: must remain compacting until retry succeeds");

            // Even before retry, a fresh reader strictly replays B (and A) with 0 compiles.
            {
                let reader = PipelineCache::open(&dev, &cfg_norm).unwrap();
                let lb = reader.library_from_source("fb1", &test_msl_kernel("k_fb1", 3)).unwrap();
                run_archive_only(|| reader.compute_pipeline_from_function(Some(0xF3), &lb, "k_fb1"))
                    .unwrap_or_else(|e| panic!("{fp:?}: B missed before retry: {e}"));
                assert_eq!(reader.stats().compiles, 0);
            }

            // Now retry flush() without fault: must complete publication, retire ONLY S_A1+S_A2,
            // retain S_B, and leave zero stray `tmp-*` files!
            let published = compact
                .flush()
                .unwrap_or_else(|e| panic!("{fp:?}: retry flush failed: {e}"))
                .expect("retry flush must return published replacement path");
            assert!(published.is_file() && idx_path(&published).is_file());
            assert!(!s_a1.exists() && !s_a2.exists(), "{fp:?}: covered shards should retire after retry");
            assert!(s_b.is_file() && idx_path(&s_b).is_file(), "{fp:?}: uncovered S_B must survive retry");
            assert!(!compact.is_compacting());
            // Second flush after successful retry is a clean no-op.
            assert!(compact.flush().unwrap().is_none());
            drop(compact);

            for entry in std::fs::read_dir(&dev_dir).unwrap().flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                assert!(!name.starts_with(TMP_PREFIX), "{fp:?}: leftover tmp file {name}");
            }

            // Fresh reader strictly verifies A1, A2, AND B hit archives with 0 compiles!
            let verify = PipelineCache::open(&dev, &cfg_norm).unwrap();
            for (k, n, v) in [(0xF1, "k_fa1", 1), (0xF2, "k_fa2", 2), (0xF3, "k_fb1", 3)] {
                let l = verify.library_from_source(n, &test_msl_kernel(n, v)).unwrap();
                run_archive_only(|| verify.compute_pipeline_from_function(Some(k), &l, n))
                    .unwrap_or_else(|e| panic!("{fp:?}: verify hit failed for {n}: {e}"));
            }
            assert_eq!((verify.stats().archive_hits, verify.stats().compiles), (3, 0));
            drop(verify);
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    fn reseal_index(bytes: &mut [u8]) {
        let (payload, checksum) = bytes.split_at_mut(bytes.len() - 8);
        checksum.copy_from_slice(&crate::hash::xxh64(payload, 0).to_le_bytes());
    }

    fn as_legacy_index(mut bytes: Vec<u8>) -> Vec<u8> {
        bytes[4..8].copy_from_slice(&1u32.to_le_bytes());
        bytes.drain(20..24);
        reseal_index(&mut bytes);
        bytes
    }

    #[test]
    fn reject_bad_index_sizes_before_reading_payload_or_reserving_rows() {
        use std::io::{Cursor, Read};

        let keys: Vec<_> = (0..513).map(|k| (KIND_COMPUTE, k)).collect();
        let valid = encode_archive_index(9, &keys, false);
        for mut bytes in [valid.clone(), as_legacy_index(valid)] {
            let size = bytes.len() as u64;
            assert_eq!(decode_archive_index(&bytes[..], size, 9).unwrap().keys, keys);
            assert!(decode_archive_index(&bytes[..bytes.len() - 1], size, 9).is_none());
            let mut too_long = Cursor::new(&bytes).chain(&[0][..]);
            assert!(decode_archive_index(&mut too_long, size, 9).is_none());
            let mut reader = Cursor::new(&bytes);
            assert!(decode_archive_index(&mut reader, size + (1 << 32), 9).is_none());
            assert!(reader.position() <= 24);
            let header = bytes.len() - 8 - keys.len() * 17;
            bytes[16..20].copy_from_slice(&u32::MAX.to_le_bytes());
            bytes.truncate(header);
            let mut sparse = Cursor::new(&bytes).chain(std::io::repeat(0)).take(8192);
            let claimed = header as u64 + u64::from(u32::MAX) * 17 + 8;
            assert!(decode_archive_index(&mut sparse, claimed, 9).is_none());
            assert!(sparse.limit() >= 8192 - 24 - 256 * 17);
        }
    }

    #[test]
    fn compaction_requires_proof_of_all_keys_at_open_and_at_retirement() {
        let dir = std::env::temp_dir().join(format!(
            "dxil_pso_index_{}_{}",
            std::process::id(),
            TMP_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("one.mtl4a");
        std::fs::write(&path, b"container").unwrap();
        let idx = idx_path(&path);
        let keys = [(KIND_COMPUTE, 3), (KIND_RENDER, 3)];
        let good = encode_archive_index(9, &[keys[1], keys[0], keys[1]], false);
        std::fs::write(&idx, &good).unwrap();
        let shard = LoadedShard {
            path: path.clone(),
            file_name: "one.mtl4a".into(),
            indexed_keys: read_archive_index(&path).unwrap().complete_keys(),
        };
        assert_eq!(shard.indexed_keys.as_deref(), Some(keys.as_slice()));
        let replacement = HashSet::from(keys);
        assert!(shard.covered_by(&replacement));
        assert!(!shard.covered_by(&HashSet::from([keys[0]])));

        // Re-check the coverage bit under the deletion lock, even if all typed keys match.
        for bytes in [as_legacy_index(good.clone()), encode_archive_index(9, &keys, true)] {
            std::fs::write(&idx, bytes).unwrap();
            let index = read_archive_index(&path).unwrap();
            assert_eq!(index.keys, keys);
            assert!(index.complete_keys().is_none());
            assert!(!shard.covered_by(&replacement));
        }
        std::fs::write(&idx, encode_archive_index(9, &[], false)).unwrap();
        assert!(read_archive_index(&path).unwrap().complete_keys().is_none());

        // A fresh checksum cannot legitimize unknown flags, versions, duplicate keys or bad sizes.
        for (offset, value) in [(20, 2), (4, 3), (41, KIND_COMPUTE), (16, 9), (8, 8)] {
            let mut bad = good.clone();
            bad[offset] = value;
            reseal_index(&mut bad);
            std::fs::write(&idx, bad).unwrap();
            assert!(read_archive_index(&path).is_none(), "offset {offset}");
        }
        let mut stale = good.clone();
        stale[20] ^= 1;
        std::fs::write(&idx, stale).unwrap();
        assert!(read_archive_index(&path).is_none());
        #[cfg(unix)]
        {
            let copy = dir.join("elsewhere.idx");
            std::fs::write(&copy, good).unwrap();
            std::fs::remove_file(&idx).unwrap();
            std::os::unix::fs::symlink(&copy, &idx).unwrap();
            assert!(read_archive_index(&path).is_none());
            assert!(!shard.covered_by(&replacement));
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn compaction_preserves_unkeyed_members_of_mixed_archives() {
        check_mixed_archive(false);
    }

    #[test]
    fn legacy_keys_still_resolve_but_cannot_prove_compaction_coverage() {
        check_mixed_archive(true);
    }

    fn check_mixed_archive(legacy: bool) {
        let Some(dev) = objc2_metal::MTLCreateSystemDefaultDevice() else {
            return;
        };
        if !dev.supportsFamily(objc2_metal::MTLGPUFamily::Metal4) {
            return;
        }
        let dir = std::env::temp_dir().join(format!(
            "dxil_pso_mixed_{}_{}",
            std::process::id(),
            TMP_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&dir).unwrap();
        let cfg = PipelineCacheConfig {
            dir: Some(dir.clone()),
            max_archives: 1,
            flush_on_drop: false,
        };
        let keyed = [(0xA1, "key_a", 1), (0xB2, "key_b", 2), (0xC3, "key_c", 3)];
        let build = |cache: &PipelineCache, (key, name, value): (u128, &str, u32)| {
            let lib = cache.library_from_source(name, &test_msl_kernel(name, value)).unwrap();
            let _ = cache.compute_pipeline_from_function(Some(key), &lib, name).unwrap();
        };
        let seed = PipelineCache::open(&dev, &cfg).unwrap();
        build(&seed, keyed[0]);
        let other = seed.library_from_source("other", &test_msl_kernel("other", 4)).unwrap();
        let _ = seed.compute_pipeline_from_function(None, &other, "other").unwrap();
        let mixed = seed.flush_incremental().unwrap().unwrap();
        build(&seed, keyed[1]);
        let b = seed.flush_incremental().unwrap().unwrap();
        build(&seed, keyed[2]);
        let c = seed.flush_incremental().unwrap().unwrap();
        drop(seed);

        if legacy {
            let idx = idx_path(&mixed);
            std::fs::write(&idx, as_legacy_index(std::fs::read(&idx).unwrap())).unwrap();
        }
        let index = read_archive_index(&mixed).unwrap();
        assert_eq!(index.has_unkeyed, (!legacy).then_some(true));
        assert_eq!(index.keys, [(KIND_COMPUTE, keyed[0].0)]);

        // The compactor sees all named keys but never builds the other pipeline.
        let compact = PipelineCache::open(&dev, &cfg).unwrap();
        assert!(compact.is_compacting());
        assert_eq!(compact.indexed_key_count(), 3);
        let before = run_archive_only(|| compact.compute_pipeline_from_function(None, &other, "other"));
        assert!(before.is_ok(), "unkeyed pipeline missing before compaction: {before:?}");
        for row in keyed {
            build(&compact, row);
        }
        let replacement = compact.flush().unwrap().unwrap();
        drop(compact);

        assert!(replacement.is_file() && idx_path(&replacement).is_file());
        assert!(!b.exists() && !c.exists(), "fully keyed archives should retire");
        let reader = PipelineCache::open(&dev, &cfg).unwrap();
        let after = run_archive_only(|| reader.compute_pipeline_from_function(None, &other, "other"));
        assert!(
            after.is_ok() && mixed.is_file() && idx_path(&mixed).is_file(),
            "lost an unkeyed pipeline during compaction: {after:?}, retained={}",
            mixed.is_file()
        );
        assert!(!reader.is_compacting());
        for (key, name, value) in keyed {
            let lib = reader.library_from_source(name, &test_msl_kernel(name, value)).unwrap();
            run_archive_only(|| reader.compute_pipeline_from_function(Some(key), &lib, name)).unwrap();
        }
        let missing = reader.library_from_source("missing", &test_msl_kernel("missing", 5)).unwrap();
        let miss = run_archive_only(|| reader.compute_pipeline_from_function(None, &missing, "missing"));
        assert!(matches!(miss, Err(Error::Metal(e)) if e.contains("archive-only cache miss")));
        assert_eq!(reader.stats().archive_hits, 4);
        assert_eq!(reader.stats().compiles, 0);
        drop(reader);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn missing_corrupt_and_empty_indexes_are_never_deleted_by_compaction() {
        let Some(dev) = objc2_metal::MTLCreateSystemDefaultDevice() else {
            return;
        };
        if !dev.supportsFamily(objc2_metal::MTLGPUFamily::Metal4) {
            return;
        }
        let dir = std::env::temp_dir().join(format!(
            "dxil_pso_unindexed_retain_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let cfg_norm = PipelineCacheConfig {
            dir: Some(dir.clone()),
            max_archives: 64,
            flush_on_drop: false,
        };

        let seed = PipelineCache::open(&dev, &cfg_norm).unwrap();
        let l1 = seed.library_from_source("u1", &test_msl_kernel("k_u1", 1)).unwrap();
        let _ = seed.compute_pipeline_from_function(Some(0x101), &l1, "k_u1").unwrap();
        let s_missing_idx = seed.flush_incremental().unwrap().unwrap();

        let l2 = seed.library_from_source("u2", &test_msl_kernel("k_u2", 2)).unwrap();
        let _ = seed.compute_pipeline_from_function(Some(0x102), &l2, "k_u2").unwrap();
        let s_corrupt_idx = seed.flush_incremental().unwrap().unwrap();

        let l3 = seed.library_from_source("u3", &test_msl_kernel("k_u3", 3)).unwrap();
        let _ = seed.compute_pipeline_from_function(None, &l3, "k_u3").unwrap();
        let s_empty_idx = seed.flush_incremental().unwrap().unwrap();

        let l4 = seed.library_from_source("u4", &test_msl_kernel("k_u4", 4)).unwrap();
        let _ = seed.compute_pipeline_from_function(Some(0x104), &l4, "k_u4").unwrap();
        let s_good1 = seed.flush_incremental().unwrap().unwrap();

        let l5 = seed.library_from_source("u5", &test_msl_kernel("k_u5", 5)).unwrap();
        let _ = seed.compute_pipeline_from_function(Some(0x105), &l5, "k_u5").unwrap();
        let s_good2 = seed.flush_incremental().unwrap().unwrap();
        drop(seed);

        // Remove one `.idx`, corrupt another `.idx` (flip checksum byte).
        std::fs::remove_file(idx_path(&s_missing_idx)).unwrap();
        let mut corrupt_bytes = std::fs::read(idx_path(&s_corrupt_idx)).unwrap();
        *corrupt_bytes.last_mut().unwrap() ^= 0xff;
        std::fs::write(idx_path(&s_corrupt_idx), &corrupt_bytes).unwrap();

        // Read-only inspect must not delete the corrupt `.idx`.
        let summary = inspect_device_cache(&dir, &dev);
        assert_eq!(summary.archive_files, 5);
        assert!(idx_path(&s_corrupt_idx).is_file(), "inspect_device_cache must be strictly read-only");

        // Compact with max_archives=1 touching ALL 5 pipelines:
        // ONLY s_good1 and s_good2 have verified non-empty `.idx` and may be deleted;
        // s_missing_idx, s_corrupt_idx, and s_empty_idx MUST ALL BE RETAINED!
        let cfg_compact = PipelineCacheConfig {
            dir: Some(dir.clone()),
            max_archives: 1,
            flush_on_drop: false,
        };
        let compact = PipelineCache::open(&dev, &cfg_compact).unwrap();
        assert!(compact.is_compacting());
        assert_eq!(compact.unindexed_archive_count(), 2);
        for (k, n, v) in [
            (Some(0x101), "k_u1", 1),
            (Some(0x102), "k_u2", 2),
            (None, "k_u3", 3),
            (Some(0x104), "k_u4", 4),
            (Some(0x105), "k_u5", 5),
        ] {
            let l = compact.library_from_source(n, &test_msl_kernel(n, v)).unwrap();
            let _ = compact.compute_pipeline_from_function(k, &l, n).unwrap();
        }
        let replacement = compact.flush().unwrap().expect("replacement published");
        drop(compact);

        assert!(replacement.is_file() && idx_path(&replacement).is_file());
        assert!(!s_good1.exists() && !s_good2.exists(), "covered verified shards should retire");
        assert!(s_missing_idx.is_file(), "shard with missing .idx must NEVER be deleted");
        assert!(s_corrupt_idx.is_file(), "shard with corrupt .idx must NEVER be deleted");
        assert!(s_empty_idx.is_file(), "shard with empty .idx (unkeyed) must NEVER be deleted");

        // The replacement itself contains the unkeyed pipeline. It is also ineligible
        // for retirement and must not trigger repeated compaction.
        let after = PipelineCache::open(&dev, &cfg_compact).unwrap();
        assert!(
            !after.is_compacting(),
            "unindexed/empty-index shards must never trigger repeated compaction"
        );
        drop(after);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn overlapping_concurrent_writers_preserve_disjoint_workloads_and_merge_ledgers() {
        let Some(dev) = objc2_metal::MTLCreateSystemDefaultDevice() else {
            return;
        };
        if !dev.supportsFamily(objc2_metal::MTLGPUFamily::Metal4) {
            return;
        }
        let dir = std::env::temp_dir().join(format!(
            "dxil_pso_concurrent_writers_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let cfg_norm = PipelineCacheConfig {
            dir: Some(dir.clone()),
            max_archives: 64,
            flush_on_drop: false,
        };

        // Seed 2 shards: S_A={kA}, S_B={kB}.
        let seed = PipelineCache::open(&dev, &cfg_norm).unwrap();
        let dev_dir = seed.dir().unwrap().to_path_buf();
        let la = seed.library_from_source("ca", &test_msl_kernel("k_ca", 100)).unwrap();
        let _ = seed.compute_pipeline_from_function(Some(0xCA1), &la, "k_ca").unwrap();
        let _s_a = seed.flush_incremental().unwrap().unwrap();
        let lb = seed.library_from_source("cb", &test_msl_kernel("k_cb", 200)).unwrap();
        let _ = seed.compute_pipeline_from_function(Some(0xCB1), &lb, "k_cb").unwrap();
        let _s_b = seed.flush_incremental().unwrap().unwrap();
        drop(seed);

        // Two overlapping compacting writers open concurrently:
        // Writer 1 runs A + new A2 and marks digest 0xAA; Writer 2 runs B + new B2 and marks 0xBB.
        let cfg_compact = PipelineCacheConfig {
            dir: Some(dir.clone()),
            max_archives: 1,
            flush_on_drop: false,
        };
        let barrier = Arc::new(std::sync::Barrier::new(2));
        let d1 = dev.clone();
        let d2 = dev.clone();
        let cfg1 = cfg_compact.clone();
        let cfg2 = cfg_compact.clone();
        let b1 = barrier.clone();
        let b2 = barrier.clone();

        let h1 = std::thread::spawn(move || {
            let c = PipelineCache::open(&d1, &cfg1).unwrap();
            assert!(c.is_compacting());
            b1.wait();
            let l1 = c.library_from_source("ca", &test_msl_kernel("k_ca", 100)).unwrap();
            let l2 = c.library_from_source("ca2", &test_msl_kernel("k_ca2", 101)).unwrap();
            let _ = c.compute_pipeline_from_function(Some(0xCA1), &l1, "k_ca").unwrap();
            let _ = c.compute_pipeline_from_function(Some(0xCA2), &l2, "k_ca2").unwrap();
            c.flush().unwrap().expect("writer 1 published");
            c.mark_manifest_prewarmed(0xAAAA_0001).unwrap();
        });
        let h2 = std::thread::spawn(move || {
            let c = PipelineCache::open(&d2, &cfg2).unwrap();
            assert!(c.is_compacting());
            b2.wait();
            let l1 = c.library_from_source("cb", &test_msl_kernel("k_cb", 200)).unwrap();
            let l2 = c.library_from_source("cb2", &test_msl_kernel("k_cb2", 201)).unwrap();
            let _ = c.compute_pipeline_from_function(Some(0xCB1), &l1, "k_cb").unwrap();
            let _ = c.compute_pipeline_from_function(Some(0xCB2), &l2, "k_cb2").unwrap();
            c.flush().unwrap().expect("writer 2 published");
            c.mark_manifest_prewarmed(0xBBBB_0002).unwrap();
        });
        h1.join().unwrap();
        h2.join().unwrap();

        // Zero leftover `tmp-*` files.
        for entry in std::fs::read_dir(&dev_dir).unwrap().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            assert!(!name.starts_with(TMP_PREFIX), "leftover tmp file: {name}");
        }

        // Fresh reader verifies ALL 4 pipelines (A1, A2, B1, B2) hit strictly and BOTH
        // manifest digests survived concurrent ledger updates.
        let verify = PipelineCache::open(&dev, &cfg_norm).unwrap();
        assert!(verify.is_manifest_prewarmed(0xAAAA_0001));
        assert!(verify.is_manifest_prewarmed(0xBBBB_0002));
        for (k, n, v) in [
            (0xCA1, "k_ca", 100),
            (0xCA2, "k_ca2", 101),
            (0xCB1, "k_cb", 200),
            (0xCB2, "k_cb2", 201),
        ] {
            let l = verify.library_from_source(n, &test_msl_kernel(n, v)).unwrap();
            run_archive_only(|| verify.compute_pipeline_from_function(Some(k), &l, n))
                .unwrap_or_else(|e| panic!("strict hit failed for {n}: {e}"));
        }
        assert_eq!((verify.stats().archive_hits, verify.stats().compiles), (4, 0));
        drop(verify);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
