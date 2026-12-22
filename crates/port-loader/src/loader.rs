//! The PE loader: mapping, relocation, import resolution, static TLS, DLL
//! initialization and the [`win32_rt::LoaderOps`] services.

use crate::thunks;
use anyhow::{anyhow, bail, Context as _, Result};
use pe_image::consts::*;
use pe_image::{ExportTarget, Exports, ImportName, Pe, RuntimeFunction};
use win32_rt::{self as w, teb, ProcName};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, RwLock};

pub const PAGE: usize = 0x1000;
const ERROR_BAD_EXE_FORMAT: u32 = 193;
/// Sentinel refcount for pinned modules (main executable, static imports, core builtins)
/// that cannot be unloaded via `FreeLibrary` (mirrors Windows' `0xFFFF` load count).
const PINNED_REF: u32 = u32::MAX;
/// Default MSVC x64 `/GS` security cookie before loader randomization.
const DEFAULT_SECURITY_COOKIE_64: u64 = 0x0000_2B99_2DDF_A232;

/// Marker error for explicit PE loads that failed image format validation
/// (corrupt/non-PE file), mapped to Win32 `ERROR_BAD_EXE_FORMAT` (193).
#[derive(Debug)]
struct BadExeFormatError(String);

impl std::fmt::Display for BadExeFormatError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for BadExeFormatError {}

/// A known provider exists but the loader cannot reserve its PE image.
#[derive(Debug)]
struct BuiltinPlacementError(String);

impl std::fmt::Display for BuiltinPlacementError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "placing builtin {}", self.0)
    }
}

/// Read and identify the PE using the same descriptor. A pathname may be
/// replaced or removed after mapping, even before the next loader call.
fn read_image_file(path: &Path) -> Result<(Vec<u8>, (u64, u64))> {
    use std::io::Read;
    use std::os::unix::fs::MetadataExt;

    let mut file = std::fs::File::open(path)
        .with_context(|| format!("opening {}", path.display()))?;
    let metadata = file.metadata()
        .with_context(|| format!("identifying {}", path.display()))?;
    let mut data = Vec::new();
    file.read_to_end(&mut data)
        .with_context(|| format!("reading {}", path.display()))?;
    Ok((data, (metadata.dev(), metadata.ino())))
}

fn parse_pe_for_load<'a>(data: &'a [u8], path: &Path) -> Result<Pe<'a>> {
    Pe::parse(data).map_err(|e| {
        if pe_image::wrong_arch_error(&e).is_some() {
            e.context(format!("parsing {}", path.display()))
        } else {
            anyhow::Error::new(BadExeFormatError(format!(
                "parsing {}: {e:#}",
                path.display()
            )))
        }
    })
}

fn load_error_to_win32(err: &anyhow::Error) -> u32 {
    if pe_image::wrong_arch_error(err).is_some()
        || err
            .chain()
            .any(|cause| cause.downcast_ref::<BadExeFormatError>().is_some())
    {
        ERROR_BAD_EXE_FORMAT
    } else if err.is::<BuiltinPlacementError>() {
        match err.downcast_ref::<std::io::Error>().and_then(std::io::Error::raw_os_error) {
            Some(libc::ENOMEM) => w::types::err::ERROR_NOT_ENOUGH_MEMORY,
            _ => w::types::err::ERROR_INVALID_ADDRESS,
        }
    } else {
        w::types::err::ERROR_MOD_NOT_FOUND
    }
}

/// Static TLS of one module.
pub struct Tls {
    pub index: u32,
    pub template_va: usize,
    pub template_len: usize,
    pub zero_fill: usize,
    pub align: usize,
}

pub enum Kind {
    Pe {
        exports: Exports,
        /// Native implementations for selected exports of this exact PE.
        hooks: &'static [w::Export],
        pdata: Vec<RuntimeFunction>,
        tls: Option<Tls>,
        entry: usize,
        is_dll: bool,
        /// Executable section RVA ranges `(start_rva, end_rva)` for distinguishing
        /// code exports from data exports.
        exec_ranges: Vec<(u32, u32)>,
    },
    Builtin {
        dll: Option<&'static w::BuiltinDll>,
        /// Export name / ordinal -> address in the fake image (thunk or data).
        by_name: HashMap<String, usize>,
        by_ordinal: HashMap<u16, usize>,
        /// Thunk address -> export name.
        thunk_names: HashMap<usize, String>,
    },
}

pub struct Module {
    /// Lowercase base name (`kernel32.dll`, `vcruntime140.dll`).
    pub name: String,
    /// Windows path (`C:\Games\AlanWake2\vcruntime140.dll`).
    pub win_path: String,
    /// Canonical host path for mapped guest PEs (`None` for builtins).
    pub host_path: Option<PathBuf>,
    file_identity: Option<(u64, u64)>,
    // An inode survives an in-place rewrite. Verified loads may reuse only
    // a DLL loaded from the same bytes, with imports resolved.
    dll_digest: Option<Vec<u8>>,
    pub base: usize,
    pub size: usize,
    pub kind: Kind,
    /// RVA of `IMAGE_TLS_DIRECTORY64` inside this mapped image (for live callback dispatch).
    pub tls_dir_rva: Option<u32>,
    pub initialized: AtomicBool,
    pub thread_calls: AtomicBool,
    pub refs: AtomicU32,
    pub ldr: AtomicUsize,
}

/// Separate record for `LOAD_LIBRARY_AS_DATAFILE` / `LOAD_LIBRARY_AS_DATAFILE_EXCLUSIVE` /
/// `LOAD_LIBRARY_AS_IMAGE_RESOURCE` mappings. Never registered in `PEB->Ldr` or `modules`,
/// never resolves imports, and never runs TLS/DllMain.
struct DatafileModule {
    /// Tagged HMODULE (`base | 1` for datafile, `base | 2` for image resource).
    handle: usize,
    base: usize,
    size: usize,
    owned_mmap: bool,
    image_identity: Option<(u64, u64)>,
    refs: AtomicU32,
}

impl Drop for DatafileModule {
    fn drop(&mut self) {
        if self.owned_mmap {
            unsafe { libc::munmap(self.base as *mut libc::c_void, self.size) };
        }
    }
}

impl Module {
    pub fn is_builtin(&self) -> bool {
        matches!(self.kind, Kind::Builtin { .. })
    }
    pub fn contains(&self, a: usize) -> bool {
        a >= self.base && a < self.base + self.size
    }
    fn entry(&self) -> usize {
        match &self.kind {
            Kind::Pe { entry, .. } => *entry,
            _ => 0,
        }
    }
    fn is_dll(&self) -> bool {
        match &self.kind {
            Kind::Pe { is_dll, .. } => *is_dll,
            _ => true,
        }
    }
    fn has_static_tls(&self) -> bool {
        matches!(&self.kind, Kind::Pe { tls: Some(_), .. })
    }
    // Guest callbacks may recursively load another DLL. The recursive
    // loader gate is held here, but never the modules or pending-list locks.
    fn notify(&self, loaded: bool) {
        if self.is_dll() {
            unsafe { w::ntdll::notify_module(loaded, self.base, self.size as u32, &self.win_path) };
        }
    }
    fn inc_ref(&self) {
        let mut cur = self.refs.load(Ordering::Acquire);
        while cur != PINNED_REF {
            let next = cur.saturating_add(1).min(PINNED_REF - 1);
            match self
                .refs
                .compare_exchange_weak(cur, next, Ordering::AcqRel, Ordering::Acquire)
            {
                Ok(previous) => {
                    if previous == 0 {
                        self.notify(true);
                    }
                    break;
                }
                Err(v) => cur = v,
            }
        }
    }
    fn dec_ref(&self) -> bool {
        let mut cur = self.refs.load(Ordering::Acquire);
        loop {
            if cur == PINNED_REF {
                return true;
            }
            if cur == 0 {
                return false;
            }
            match self
                .refs
                .compare_exchange_weak(cur, cur - 1, Ordering::AcqRel, Ordering::Acquire)
            {
                Ok(previous) => {
                    if previous == 1 {
                        self.notify(false);
                    }
                    return true;
                }
                Err(v) => cur = v,
            }
        }
    }
    fn read_mapped_u64(addr: usize) -> Option<u64> {
        if addr < 0x10000 {
            return None;
        }
        let mut buf = [0u8; 8];
        if !w::crash::safe_read(addr as u64, &mut buf) {
            return None;
        }
        Some(u64::from_le_bytes(buf))
    }
    /// Dispatch TLS callbacks by reading `IMAGE_TLS_DIRECTORY64.AddressOfCallBacks`
    /// dynamically from the mapped image (matches Windows `LdrpCallTlsInitializers`).
    fn call_tls_callbacks(&self, reason: u32) {
        let Some(tls_rva) = self.tls_dir_rva else { return };
        let Some(dir_end) = (tls_rva as usize).checked_add(40) else { return };
        if dir_end > self.size {
            return;
        }
        let Some(dir_addr) = self.base.checked_add(tls_rva as usize) else { return };
        let Some(cb_table_va) = Self::read_mapped_u64(dir_addr + 24) else { return };
        if cb_table_va == 0 {
            return;
        }
        for i in 0..1024usize {
            let Some(slot) = (cb_table_va as usize).checked_add(i * 8) else { break };
            let Some(cb) = Self::read_mapped_u64(slot) else { break };
            if cb == 0 {
                break;
            }
            log::debug!("{}: TLS callback {} (reason={reason})", self.name, w::symbolize(cb as usize));
            unsafe { call_dll_entry(cb as usize, self.base, reason, 0) };
        }
    }
}

/// Unlink a `LIST_ENTRY` node from its doubly-linked `PEB->Ldr` list if linked.
unsafe fn unlink_list_entry(e: *mut teb::ListEntry) {
    if e.is_null() {
        return;
    }
    let flink = (*e).flink;
    let blink = (*e).blink;
    if !flink.is_null() && !blink.is_null() && flink != e && blink != e {
        (*blink).flink = flink;
        (*flink).blink = blink;
    }
    (*e).flink = e;
    (*e).blink = e;
}

/// Generate a non-zero, non-default 48-bit x64 `/GS` security cookie (top 16 bits zero).
fn random_security_cookie_64() -> u64 {
    for _ in 0..8 {
        let mut bytes = [0u8; 8];
        let rc = unsafe { libc::getentropy(bytes.as_mut_ptr() as *mut libc::c_void, bytes.len()) };
        let raw = if rc == 0 {
            u64::from_le_bytes(bytes)
        } else {
            let pid = unsafe { libc::getpid() as u64 };
            let t = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0x1234_5678, |d| d.as_nanos() as u64);
            t ^ (pid.wrapping_mul(0x9E37_79B9_7F4A_7C15))
        };
        let cookie = raw & 0x0000_FFFF_FFFF_FFFF;
        if cookie != 0 && cookie != DEFAULT_SECURITY_COOKIE_64 {
            return cookie;
        }
    }
    0x0000_5A3C_7E19_B4D1
}

/// Initialize the PE `IMAGE_LOAD_CONFIG_DIRECTORY64.SecurityCookie` slot in a mapped image
/// when it still holds the default MSVC x64 sentinel (`0x00002B992DDFA232`).
/// Must run after base relocations and before section protections are locked read-only.
fn init_security_cookie(base: usize, size: usize, pe: &Pe<'_>, norm: &str) {
    let lc_dir = pe.headers.dir(IMAGE_DIRECTORY_ENTRY_LOAD_CONFIG);
    if lc_dir.rva == 0 {
        return;
    }
    let lc_rva = lc_dir.rva as usize;
    if lc_rva.saturating_add(0x60) > size {
        return;
    }
    let lc_addr = base + lc_rva;
    let lc_size = unsafe { std::ptr::read_unaligned(lc_addr as *const u32) };
    if lc_size < 0x60 {
        return;
    }
    let cookie_va = unsafe { std::ptr::read_unaligned((lc_addr + 0x58) as *const u64) } as usize;
    if cookie_va == 0 || cookie_va < base || cookie_va.saturating_add(8) > base.saturating_add(size) {
        return;
    }
    let cur = unsafe { std::ptr::read_unaligned(cookie_va as *const u64) };
    if cur == DEFAULT_SECURITY_COOKIE_64 {
        let new_cookie = random_security_cookie_64();
        unsafe { std::ptr::write_unaligned(cookie_va as *mut u64, new_cookie) };
        log::debug!("{norm}: initialized LoadConfig SecurityCookie at 0x{cookie_va:x}");
    }
}

/// Recursive lock (Windows' loader lock is re-entrant: DllMain may call
/// LoadLibrary).
struct ReentrantLock {
    state: Mutex<(u32, u32)>, // (owner tid, depth)
    cv: Condvar,
}

struct ReentrantGuard<'a>(&'a ReentrantLock);

fn host_tid() -> u32 {
    let mut t: u64 = 0;
    unsafe { libc::pthread_threadid_np(0 as libc::pthread_t, &mut t) };
    t as u32
}

impl ReentrantLock {
    const fn new() -> Self {
        ReentrantLock { state: Mutex::new((0, 0)), cv: Condvar::new() }
    }
    fn lock(&self) -> ReentrantGuard<'_> {
        let me = host_tid();
        let mut s = self.state.lock().unwrap();
        while s.1 > 0 && s.0 != me {
            s = self.cv.wait(s).unwrap();
        }
        s.0 = me;
        s.1 += 1;
        ReentrantGuard(self)
    }
}

impl Drop for ReentrantGuard<'_> {
    fn drop(&mut self) {
        let mut s = self.0.state.lock().unwrap();
        s.1 -= 1;
        if s.1 == 0 {
            s.0 = 0;
            self.0.cv.notify_all();
        }
    }
}

/// Fixed capacity of every thread's ThreadLocalStoragePointer array, so
/// DLLs with TLS loaded at runtime can be added to existing threads in place.
const TLS_ARRAY_CAP: usize = 256;

pub struct Loader {
    pub game_dir: PathBuf,
    pub game_win_dir: String,
    pub trace: bool,
    routing: port_manifest::DllRoutingTable,
    v8_jitless: bool,
    modules: RwLock<Vec<Arc<Module>>>,
    datafile_modules: RwLock<Vec<Arc<DatafileModule>>>,
    /// Modules mapped + resolved but not yet initialized (dependency order),
    /// tagged with a sequence number so a nested LoadLibrary only initializes
    /// what it loaded itself.
    pending_init: Mutex<Vec<(u64, Arc<Module>)>>,
    /// Successful PE initializations in dependency order. Only explicit
    /// guest process shutdown drains this list.
    detach_order: Mutex<Vec<Arc<Module>>>,
    pending_seq: std::sync::atomic::AtomicU64,
    tls_modules: RwLock<Vec<Arc<Module>>>,
    next_tls: AtomicU32,
    lock: ReentrantLock,
    exe: OnceLock<Arc<Module>>,
    /// Cache of trace thunks per (dll, name) so GetProcAddress is stable.
    trace_cache: Mutex<HashMap<(String, String), usize>>,
    /// Immutable guest-visible thunk page for the fixed verified Winsock2 extensions.
    wsa_ext_thunks: OnceLock<crate::builtin_image::FixedThunkPage>,
    /// Count of unresolved static imports (trap thunks installed).
    pub traps: AtomicU32,
    /// `dll!name` of every unresolved static import.
    pub unresolved: Mutex<std::collections::BTreeSet<String>>,
    /// Keep EXE placement across startup and plugin placement until LoadLibrary.
    reserved_aot_slots: Mutex<HashMap<String, ImageReservation>>,
    /// Next guest address for movable DLLs in an explicit macOS object build.
    static_layout: OnceLock<Mutex<usize>>,
}

static LOADER: OnceLock<Loader> = OnceLock::new();

pub fn get() -> &'static Loader {
    LOADER.get().expect("loader not initialized")
}

pub fn try_get() -> Option<&'static Loader> {
    LOADER.get()
}

impl Loader {
    fn new_instance(
        game_dir: PathBuf,
        game_win_dir: String,
        trace: bool,
        routing: port_manifest::DllRoutingTable,
        v8_jitless: bool,
    ) -> Self {
        Loader {
            game_dir,
            game_win_dir,
            trace,
            routing,
            v8_jitless,
            modules: RwLock::new(Vec::new()),
            datafile_modules: RwLock::new(Vec::new()),
            pending_init: Mutex::new(Vec::new()),
            detach_order: Mutex::new(Vec::new()),
            pending_seq: std::sync::atomic::AtomicU64::new(0),
            tls_modules: RwLock::new(Vec::new()),
            next_tls: AtomicU32::new(0),
            lock: ReentrantLock::new(),
            exe: OnceLock::new(),
            trace_cache: Mutex::new(HashMap::new()),
            wsa_ext_thunks: OnceLock::new(),
            traps: AtomicU32::new(0),
            unresolved: Mutex::new(Default::default()),
            reserved_aot_slots: Mutex::new(HashMap::new()),
            static_layout: OnceLock::new(),
        }
    }
}

/// Exclusive ownership of a fresh, inaccessible anonymous mapping. Never
/// replace an existing mapping, including when the hint is unavailable.
#[derive(Debug)]
pub(crate) struct ImageReservation {
    base: usize,
    size: usize,
}

impl ImageReservation {
    /// Return the actual address on a miss for placement diagnostics.
    pub(crate) fn try_reserve(base: usize, size: usize) -> Result<Self, usize> {
        if base == 0 || size == 0 || base.checked_add(size).is_none() {
            return Err(libc::MAP_FAILED as usize);
        }
        let p = unsafe {
            libc::mmap(
                base as *mut libc::c_void,
                size,
                libc::PROT_NONE,
                libc::MAP_PRIVATE | libc::MAP_ANON,
                -1,
                0,
            )
        };
        if p == libc::MAP_FAILED {
            return Err(p as usize);
        }
        let slot = Self { base: p as usize, size };
        if slot.base != base {
            return Err(slot.base);
        }
        Ok(slot)
    }

    fn activate(self, base: usize, size: usize) -> Option<usize> {
        // Recheck the actual PE headers. A stale hint must never enlarge the
        // writable range or move the image into some other reservation.
        if self.base != base || self.size != size {
            return None;
        }
        let rc = unsafe {
            libc::mprotect(base as *mut libc::c_void, size, libc::PROT_READ | libc::PROT_WRITE)
        };
        if rc != 0 {
            return None;
        }
        // The mapped image takes ownership, exactly as for map_image_memory.
        std::mem::forget(self);
        Some(base)
    }
}

impl Drop for ImageReservation {
    fn drop(&mut self) {
        unsafe { libc::munmap(self.base as *mut libc::c_void, self.size) };
    }
}

/// Fast header-only peek of a PE32+ file's `(image_base, page_aligned_size_of_image, is_dll)`.
pub(crate) fn peek_pe_preferred_window(path: &Path) -> Option<(usize, usize, bool)> {
    use std::io::Read;
    let mut f = std::fs::File::open(path).ok()?;
    let mut buf = [0u8; 4096];
    let n = f.read(&mut buf).ok()?;
    if n < 0x40 || &buf[0..2] != b"MZ" {
        return None;
    }
    let lfanew = u32::from_le_bytes(buf[0x3C..0x40].try_into().ok()?) as usize;
    if lfanew.checked_add(24 + 64)? > n || &buf[lfanew..lfanew + 4] != b"PE\0\0" {
        return None;
    }
    let machine = u16::from_le_bytes(buf[lfanew + 4..lfanew + 6].try_into().ok()?);
    if machine != IMAGE_FILE_MACHINE_AMD64 {
        return None;
    }
    let characteristics = u16::from_le_bytes(buf[lfanew + 22..lfanew + 24].try_into().ok()?);
    let is_dll = (characteristics & 0x2000) != 0;
    let opt = lfanew + 24;
    let magic = u16::from_le_bytes(buf[opt..opt + 2].try_into().ok()?);
    if magic != IMAGE_NT_OPTIONAL_HDR64_MAGIC {
        return None;
    }
    let image_base = u64::from_le_bytes(buf[opt + 24..opt + 32].try_into().ok()?) as usize;
    let size_of_image = u32::from_le_bytes(buf[opt + 56..opt + 60].try_into().ok()?) as usize;
    let aligned_size = (size_of_image + PAGE - 1) & !(PAGE - 1);
    (image_base != 0 && aligned_size != 0).then_some((image_base, aligned_size, is_dll))
}

pub fn init_with_routing(
    game_dir: PathBuf,
    game_win_dir: String,
    trace: bool,
    routing: port_manifest::DllRoutingTable,
    v8_jitless: bool,
) -> &'static Loader {
    let l = Loader::new_instance(game_dir, game_win_dir, trace, routing, v8_jitless);
    if LOADER.set(l).is_err() {
        panic!("loader::init called twice");
    }
    let l = get();
    w::set_loader(l);
    l
}

#[allow(dead_code)]
pub fn init(game_dir: PathBuf, game_win_dir: String, trace: bool) -> &'static Loader {
    let extra = std::env::var("PORT_BUILTIN_OVERRIDES")
        .or_else(|_| std::env::var("AW2_BUILTIN_OVERRIDES"))
        .ok();
    let routing = port_manifest::DllRoutingTable::from_legacy_override_spec(extra.as_deref());
    init_with_routing(game_dir, game_win_dir, trace, routing, false)
}

/// How a DLL name resolves.
#[derive(Debug, PartialEq, Eq)]
enum Source {
    GameDir(PathBuf),
    Builtin(String),
}

/// A preferred plugin address may be unavailable at run time. An explicit
/// offline EXE layout must either be reproduced exactly or fail the build.
#[derive(Clone, Copy)]
enum Placement {
    Preferred(Option<usize>),
    StaticExe(usize),
}

fn can_move_for_static_layout(pe: &Pe<'_>) -> Result<bool> {
    const LARGE_ADDRESS_AWARE: u16 = 0x0020;
    let h = &pe.headers;
    if h.relocs_stripped()
        || h.characteristics & LARGE_ADDRESS_AWARE == 0
        || h.dll_characteristics & IMAGE_DLLCHARACTERISTICS_DYNAMIC_BASE == 0
    {
        return Ok(false);
    }
    let relocs = pe.relocations()?;
    Ok(!relocs.is_empty() && relocs.iter().all(|r| r.kind == IMAGE_REL_BASED_DIR64))
}

fn validate_static_exe(pe: &Pe<'_>, base: usize, size: usize) -> Result<()> {
    let h = &pe.headers;
    if h.is_dll() {
        bail!("--static-exe-base requires an EXE, not a DLL");
    }
    if base < 1 << 32 || base & 0xffff != 0 || size == 0
        || base.checked_add(size).is_none_or(|end| end > 1 << 47)
    {
        bail!("invalid --static-exe-base image range 0x{base:x}+0x{size:x}");
    }
    if base as u64 != h.image_base && !can_move_for_static_layout(pe)? {
        bail!("--static-exe-base requires a large-address-aware DYNAMIC_BASE executable with DIR64 fixups");
    }
    Ok(())
}

/// Internal search & mapping options threaded through `load_with_opts` / `load_pe_with_opts`.
#[derive(Clone, Debug, Default)]
struct LoadOptions {
    flags: u32,
    /// Explicit search directories (e.g. from `LdrLoadDll` `PathToFile` semicolon-separated list).
    extra_search_dirs: Vec<PathBuf>,
    /// Module directory propagated for `LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR`,
    /// `LOAD_WITH_ALTERED_SEARCH_PATH`, or offline plugin prewarming.
    dll_load_dir: Option<PathBuf>,
    /// True during static import resolution (unknown DLLs become trapping empty builtins).
    static_import: bool,
    /// True during offline prewarm (map + resolve imports without executing TLS/DllMain).
    prewarm: bool,
}

impl LoadOptions {
    fn modern_search_mask(&self, cfg: &w::kernel32::module::DllSearchConfig) -> Option<u32> {
        use w::kernel32::module::*;
        let explicit = self.flags & LOAD_LIBRARY_SEARCH_FLAGS_MASK;
        let mut mask = if explicit != 0 {
            explicit
        } else if self.flags & LOAD_WITH_ALTERED_SEARCH_PATH == 0 {
            cfg.default_dirs_mask?
        } else {
            return None;
        };
        if mask & LOAD_LIBRARY_SEARCH_DEFAULT_DIRS != 0 {
            mask |= LOAD_LIBRARY_SEARCH_APPLICATION_DIR
                | LOAD_LIBRARY_SEARCH_USER_DIRS
                | LOAD_LIBRARY_SEARCH_SYSTEM32;
        }
        Some(mask)
    }
}

fn find_in_dir_ci(dir: &Path, base_name: &str) -> Option<PathBuf> {
    if !dir.is_dir() {
        return None;
    }
    let direct = dir.join(base_name);
    if direct.is_file() {
        return Some(direct);
    }
    std::fs::read_dir(dir).ok()?.filter_map(|e| e.ok()).find_map(|e| {
        let n = e.file_name();
        let n = n.to_str()?;
        (n.eq_ignore_ascii_case(base_name) && e.path().is_file()).then(|| e.path())
    })
}

/// Filter a bare-name DLL search-path candidate against the 64-bit AMD64 PE32+
/// architecture requirement.
///
/// Mirrors Windows' 64-bit loader (`LdrpMapDllSearchPath`): when a search-path
/// directory contains a wrong-architecture PE (PE32 `0x10b`, ROM `0x107`, or a
/// non-AMD64 `Machine`), log it clearly and return `None` so the caller continues
/// down the remaining DLL search order (and ultimately System32 / builtins).
fn accept_search_candidate(
    norm: &str,
    candidate: PathBuf,
    skipped: &mut Vec<PathBuf>,
) -> Option<PathBuf> {
    let canon = std::fs::canonicalize(&candidate).unwrap_or_else(|_| candidate.clone());
    if skipped.iter().any(|p| p == &canon) {
        return None;
    }
    match pe_image::probe_pe_arch_file(&candidate) {
        Ok(pe_image::PeArchProbe::Amd64Pe32Plus) | Ok(pe_image::PeArchProbe::NotPe) => {
            Some(candidate)
        }
        Ok(pe_image::PeArchProbe::WrongArch(err)) => {
            log::warn!(
                "{norm}: skipping wrong-architecture PE candidate {} ({err}); continuing DLL search order",
                candidate.display()
            );
            skipped.push(canon);
            None
        }
        Err(_) => None,
    }
}

const PREWARM_SKIPPED_DIR_NAMES: &[&str] = &[
    ".git",
    ".hg",
    ".svn",
    "__pycache__",
    "shadercache",
    "shader_cache",
    "aotcache",
    "aot_cache",
    "crashdumps",
    "logs",
    "savegames",
    "saves",
];

fn warn_non_pe32_plus_file(
    p: &Path,
    root_canon: &Path,
    primary_canon: Option<&Path>,
    warned: &mut std::collections::HashSet<PathBuf>,
) {
    let Ok(canon) = std::fs::canonicalize(p) else {
        return;
    };
    if !canon.starts_with(root_canon) || !canon.is_file() {
        return;
    }
    if primary_canon.is_some_and(|pe| pe == canon.as_path()) {
        return;
    }
    match pe_image::probe_pe_arch_file(&canon) {
        Ok(pe_image::PeArchProbe::Amd64Pe32Plus) => {}
        Ok(pe_image::PeArchProbe::WrongArch(err)) => {
            if warned.insert(canon) {
                log::warn!("prewarm: skipping non-PE32+ file {} ({err})", p.display());
            }
        }
        Ok(pe_image::PeArchProbe::NotPe) => {
            if warned.insert(canon) {
                log::warn!(
                    "prewarm: skipping non-PE32+ file {} (not a valid PE image)",
                    p.display()
                );
            }
        }
        Err(err) => {
            if warned.insert(canon) {
                log::warn!("prewarm: skipping unreadable file {} ({err})", p.display());
            }
        }
    }
}

fn warn_non_pe32_plus_dir(
    dir: &Path,
    root_canon: &Path,
    primary_canon: Option<&Path>,
    depth: usize,
    visited_dirs: &mut std::collections::HashSet<PathBuf>,
    warned: &mut std::collections::HashSet<PathBuf>,
) {
    const MAX_DEPTH: usize = 12;
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = rd.filter_map(|e| e.ok()).collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        let p = entry.path();
        if ft.is_symlink() {
            if port_manifest::has_plugin_extension(&p) {
                warn_non_pe32_plus_file(&p, root_canon, primary_canon, warned);
            }
            continue;
        }
        if ft.is_dir() {
            if depth >= MAX_DEPTH {
                continue;
            }
            if let Some(name) = entry.file_name().to_str() {
                if PREWARM_SKIPPED_DIR_NAMES
                    .iter()
                    .any(|skip| name.eq_ignore_ascii_case(skip))
                {
                    continue;
                }
            }
            let Ok(canon) = std::fs::canonicalize(&p) else {
                continue;
            };
            if canon.starts_with(root_canon) && visited_dirs.insert(canon) {
                warn_non_pe32_plus_dir(&p, root_canon, primary_canon, depth + 1, visited_dirs, warned);
            }
            continue;
        }
        if ft.is_file() && port_manifest::has_plugin_extension(&p) {
            warn_non_pe32_plus_file(&p, root_canon, primary_canon, warned);
        }
    }
}

fn parse_search_path_dirs(search_path: &str) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    for part in search_path.split(';') {
        let trimmed = part.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(host) = w::path::to_host(trimmed) {
            if host.is_dir() {
                dirs.push(host);
            }
        }
    }
    dirs
}

fn host_prot(ch: u32) -> i32 {
    let mut p = 0;
    if ch & IMAGE_SCN_MEM_READ != 0 {
        p |= libc::PROT_READ;
    }
    if ch & IMAGE_SCN_MEM_WRITE != 0 {
        p |= libc::PROT_WRITE;
    }
    if ch & IMAGE_SCN_MEM_EXECUTE != 0 {
        #[cfg(target_arch = "x86_64")]
        {
            p |= libc::PROT_EXEC | libc::PROT_READ;
        }
        #[cfg(not(target_arch = "x86_64"))]
        {
            p |= libc::PROT_READ;
        }
    }
    p
}

fn win_prot(ch: u32) -> u32 {
    use win32_rt::kernel32::memory::*;
    let (r, wr, x) = (ch & IMAGE_SCN_MEM_READ != 0, ch & IMAGE_SCN_MEM_WRITE != 0, ch & IMAGE_SCN_MEM_EXECUTE != 0);
    match (x, wr, r) {
        (true, true, _) => PAGE_EXECUTE_WRITECOPY,
        (true, false, _) => PAGE_EXECUTE_READ,
        (false, true, _) => PAGE_WRITECOPY,
        (false, false, true) => PAGE_READONLY,
        _ => PAGE_NOACCESS,
    }
}

impl Loader {
    pub fn modules(&self) -> Vec<Arc<Module>> {
        self.modules.read().unwrap().clone()
    }

    #[allow(dead_code)]
    pub fn exe(&self) -> Option<&Arc<Module>> {
        self.exe.get()
    }

    fn find_loaded(&self, norm: &str) -> Option<Arc<Module>> {
        self.modules.read().unwrap().iter().find(|m| m.name == norm).cloned()
    }

    fn find_loaded_by_host_path(&self, host: &Path) -> Option<Arc<Module>> {
        let canon = std::fs::canonicalize(host).unwrap_or_else(|_| host.to_path_buf());
        self.modules
            .read()
            .unwrap()
            .iter()
            .find(|m| m.host_path.as_ref().is_some_and(|p| p == &canon))
            .cloned()
    }

    fn find_loaded_by_verified_identity(
        &self,
        host_canon: &Path,
        identity: (u64, u64),
    ) -> Option<Arc<Module>> {
        self.modules
            .read()
            .unwrap()
            .iter()
            .find(|m| {
                m.file_identity == Some(identity)
                    && m.host_path.as_deref() == Some(host_canon)
            })
            .cloned()
    }

    /// Resolve an explicit absolute guest path directly through the mount table
    /// (never builtins, fallback directories, or DLL search), reject symlink or
    /// guest-link path substitution, and verify that the live host path has the
    /// exact `(dev, ino)` of the still-open regular `file`.
    fn resolve_verified_host_path(
        name: &str,
        file: &std::fs::File,
    ) -> Result<(PathBuf, PathBuf, String, (u64, u64)), u32> {
        use std::os::unix::fs::MetadataExt;
        use std::path::Component;

        if name.is_empty()
            || name != name.trim()
            || name.contains('\0')
            || !w::kernel32::module::is_absolute_win_path(name)
            || w::path::device_name(name).is_some()
        {
            return Err(w::types::err::ERROR_INVALID_PARAMETER);
        }
        let leaf = name.rsplit(['\\', '/']).next().unwrap_or("");
        if matches!(leaf, "" | "." | "..") {
            return Err(w::types::err::ERROR_INVALID_PARAMETER);
        }

        let file_meta = file
            .metadata()
            .map_err(|_| w::types::err::ERROR_INVALID_HANDLE)?;
        if !file_meta.file_type().is_file() {
            return Err(w::types::err::ERROR_ACCESS_DENIED);
        }
        let identity = (file_meta.dev(), file_meta.ino());

        let norm_win = w::path::normalize(name);
        let upper = norm_win.to_ascii_uppercase();
        let (mount_key, mount_host) = w::path::list_mounts()
            .into_iter()
            .find_map(|(display, host_dir)| {
                let key = display.to_ascii_uppercase();
                if key.is_empty() {
                    return None;
                }
                let matches = upper == key
                    || (upper.starts_with(&key)
                        && upper.as_bytes().get(key.len()) == Some(&b'\\'));
                matches.then_some((key, host_dir))
            })
            .ok_or(w::types::err::ERROR_MOD_NOT_FOUND)?;

        let rest = norm_win
            .get(mount_key.len()..)
            .unwrap_or("")
            .trim_start_matches('\\');
        let expected_comps: Vec<&str> = rest.split('\\').filter(|c| !c.is_empty()).collect();
        if expected_comps.is_empty() {
            return Err(w::types::err::ERROR_INVALID_PARAMETER);
        }

        let host = w::path::to_host(name).ok_or(w::types::err::ERROR_MOD_NOT_FOUND)?;
        let rel_host = host
            .strip_prefix(&mount_host)
            .map_err(|_| w::types::err::ERROR_ACCESS_DENIED)?;
        let mut rel_comps: Vec<&std::ffi::OsStr> = Vec::with_capacity(expected_comps.len());
        for comp in rel_host.components() {
            match comp {
                Component::Normal(s) => rel_comps.push(s),
                _ => return Err(w::types::err::ERROR_ACCESS_DENIED),
            }
        }
        if rel_comps.len() != expected_comps.len()
            || !rel_comps
                .iter()
                .zip(expected_comps.iter())
                .all(|(actual, expected)| {
                    actual
                        .to_str()
                        .is_some_and(|s| s.eq_ignore_ascii_case(expected))
                })
        {
            return Err(w::types::err::ERROR_ACCESS_DENIED);
        }

        let map_meta_err = |e: std::io::Error| {
            if e.kind() == std::io::ErrorKind::NotFound {
                w::types::err::ERROR_MOD_NOT_FOUND
            } else {
                w::types::err::ERROR_ACCESS_DENIED
            }
        };

        let mut cur = mount_host;
        for (idx, comp) in rel_comps.iter().enumerate() {
            cur.push(comp);
            let meta = std::fs::symlink_metadata(&cur).map_err(map_meta_err)?;
            if meta.file_type().is_symlink() {
                return Err(w::types::err::ERROR_ACCESS_DENIED);
            }
            if idx + 1 < rel_comps.len() {
                if !meta.file_type().is_dir() {
                    return Err(w::types::err::ERROR_MOD_NOT_FOUND);
                }
            } else if !meta.file_type().is_file() || (meta.dev(), meta.ino()) != identity {
                return Err(w::types::err::ERROR_ACCESS_DENIED);
            }
        }

        let host_canon = std::fs::canonicalize(&host).map_err(map_meta_err)?;
        let canon_meta = std::fs::symlink_metadata(&host_canon).map_err(map_meta_err)?;
        if canon_meta.file_type().is_symlink()
            || !canon_meta.file_type().is_file()
            || (canon_meta.dev(), canon_meta.ino()) != identity
        {
            return Err(w::types::err::ERROR_ACCESS_DENIED);
        }

        let win_path = w::path::to_win(&host)
            .filter(|win| win.eq_ignore_ascii_case(&norm_win))
            .unwrap_or(norm_win);
        Ok((host, host_canon, win_path, identity))
    }

    pub fn module_at(&self, addr: usize) -> Option<Arc<Module>> {
        self.modules.read().unwrap().iter().find(|m| m.contains(addr)).cloned()
    }

    fn module_by_base(&self, base: usize) -> Option<Arc<Module>> {
        self.modules.read().unwrap().iter().find(|m| m.base == base).cloned()
    }

    /// Resolve a relative path component-by-component case-insensitively under `base_dir`.
    fn find_rel_in_dir(base_dir: &Path, rel: &str) -> Option<PathBuf> {
        let mut cur = base_dir.to_path_buf();
        for comp in rel.split(['\\', '/']).filter(|c| !c.is_empty() && *c != ".") {
            if comp == ".." {
                cur.pop();
                continue;
            }
            let direct = cur.join(comp);
            if direct.exists() {
                cur = direct;
                continue;
            }
            let found = std::fs::read_dir(&cur).ok()?.filter_map(|e| e.ok()).find_map(|e| {
                let n = e.file_name();
                let n = n.to_str()?;
                n.eq_ignore_ascii_case(comp).then(|| e.path())
            })?;
            cur = found;
        }
        cur.is_file().then_some(cur)
    }

    /// Resolve an explicit path (`name` contains `\` or `/`) to a guest PE file on disk.
    fn resolve_explicit_guest_pe(&self, name: &str, norm: &str, allow_sysdir_guest: bool) -> Option<PathBuf> {
        let win_abs = w::path::absolute(name);
        let win_up = win_abs.to_ascii_uppercase();
        let in_sysdir = win_up.starts_with("C:\\WINDOWS\\SYSTEM32\\")
            || win_up.starts_with("C:\\WINDOWS\\SYSWOW64\\");
        if in_sysdir && !allow_sysdir_guest && w::find_builtin(norm).is_some() {
            return None;
        }
        if let Some(h) = w::path::to_host(name) {
            if h.is_file() {
                return Some(h);
            }
        }
        // Fallback for relative paths (e.g. `plugins\foo.pyd`) when CWD differs from `game_dir`.
        if !w::kernel32::module::is_absolute_win_path(name) {
            if let Some(h) = Self::find_rel_in_dir(&self.game_dir, name) {
                return Some(h);
            }
        }
        None
    }

    /// Search for a bare DLL filename according to `LoadLibraryExW` search flags,
    /// `SetDefaultDllDirectories`, `AddDllDirectory`, `SetDllDirectoryW/A`, and
    /// `LdrLoadDll` `PathToFile` hints.
    ///
    /// Wrong-architecture PE candidates (PE32 `0x10b` or non-AMD64 `Machine`) are
    /// logged and skipped so search continues down the remaining search order.
    ///
    /// Returns `(guest_pe_path, allow_system32_builtins)`.
    fn search_bare_guest_pe(
        &self,
        norm: &str,
        opts: &LoadOptions,
        cfg: &w::kernel32::module::DllSearchConfig,
    ) -> (Option<PathBuf>, bool) {
        use w::kernel32::module::*;
        use std::os::unix::fs::MetadataExt;

        let mut skipped = Vec::new();
        let mut find_valid = |dir: &Path| -> Option<PathBuf> {
            let p = find_in_dir_ci(dir, norm)?;
            // An executable in System32 can find a parent runner's on-disk
            // builtin through the application directory, CWD or a mount alias.
            // Its thunks have no dispatch registrations in this process. Apply
            // the same exclusion as the System32 search step below, leaving
            // the routing policy and search flags to decide builtin fallback.
            if opts.flags & DATAFILE_LOAD_FLAGS_MASK == 0 && w::find_builtin(norm).is_some() {
                if let Some(system) = w::path::to_host(r"C:\Windows\System32") {
                    if let (Ok(a), Ok(b)) = (dir.metadata(), system.metadata()) {
                        if (a.dev(), a.ino()) == (b.dev(), b.ino()) {
                            return None;
                        }
                    }
                }
            }
            accept_search_candidate(norm, p, &mut skipped)
        };

        // 0. Explicit `LdrLoadDll` `PathToFile` directories take highest priority.
        for dir in &opts.extra_search_dirs {
            if let Some(p) = find_valid(dir) {
                return (Some(p), true);
            }
        }

        if let Some(mask) = opts.modern_search_mask(cfg) {
            if (mask & LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR != 0) || opts.prewarm {
                if let Some(ref d) = opts.dll_load_dir {
                    if let Some(p) = find_valid(d) {
                        return (Some(p), (mask & LOAD_LIBRARY_SEARCH_SYSTEM32) != 0);
                    }
                }
            }
            if mask & LOAD_LIBRARY_SEARCH_APPLICATION_DIR != 0 {
                if let Some(p) = find_valid(&self.game_dir) {
                    return (Some(p), (mask & LOAD_LIBRARY_SEARCH_SYSTEM32) != 0);
                }
            }
            if mask & LOAD_LIBRARY_SEARCH_USER_DIRS != 0 {
                // Search AddDllDirectory entries (most recently added first), then legacy SetDllDirectory.
                for win_dir in cfg.added_dirs.iter().rev() {
                    if let Some(host_dir) = w::path::to_host(win_dir) {
                        if let Some(p) = find_valid(&host_dir) {
                            return (Some(p), (mask & LOAD_LIBRARY_SEARCH_SYSTEM32) != 0);
                        }
                    }
                }
                if let Some(Some(ref legacy_dir)) = cfg.legacy_dll_dir {
                    if let Some(host_dir) = w::path::to_host(legacy_dir) {
                        if let Some(p) = find_valid(&host_dir) {
                            return (Some(p), (mask & LOAD_LIBRARY_SEARCH_SYSTEM32) != 0);
                        }
                    }
                }
            }
            let allow_sys32 = (mask & LOAD_LIBRARY_SEARCH_SYSTEM32) != 0;
            if allow_sys32 && w::find_builtin(norm).is_none() {
                if let Some(sys32) = w::path::to_host("C:\\Windows\\System32") {
                    if let Some(p) = find_valid(&sys32) {
                        return (Some(p), true);
                    }
                }
            }
            return (None, allow_sys32);
        }

        if opts.flags & LOAD_WITH_ALTERED_SEARCH_PATH != 0 {
            // Altered search path: DLL's own directory replaces the application directory.
            if let Some(ref d) = opts.dll_load_dir {
                if let Some(p) = find_valid(d) {
                    return (Some(p), true);
                }
            }
            match &cfg.legacy_dll_dir {
                Some(Some(legacy_dir)) => {
                    if let Some(host_dir) = w::path::to_host(legacy_dir) {
                        if let Some(p) = find_valid(&host_dir) {
                            return (Some(p), true);
                        }
                    }
                }
                Some(None) => {
                    // SetDllDirectory("") explicitly removes CWD from search order.
                }
                None => {
                    if let Some(cwd_host) = w::path::to_host(&w::path::cwd()) {
                        if let Some(p) = find_valid(&cwd_host) {
                            return (Some(p), true);
                        }
                    }
                }
            }
            if w::find_builtin(norm).is_none() {
                if let Some(sys32) = w::path::to_host("C:\\Windows\\System32") {
                    if let Some(p) = find_valid(&sys32) {
                        return (Some(p), true);
                    }
                }
            }
            return (None, true);
        }

        // Standard Windows legacy default search order:
        // 1. Propagated dll_load_dir (during offline prewarm)
        if opts.prewarm {
            if let Some(ref d) = opts.dll_load_dir {
                if let Some(p) = find_valid(d) {
                    return (Some(p), true);
                }
            }
        }
        // 2. Application directory (game_dir)
        if let Some(p) = find_valid(&self.game_dir) {
            return (Some(p), true);
        }
        // 3. SetDllDirectory(dir) OR CWD (unless SetDllDirectory("") disabled CWD)
        match &cfg.legacy_dll_dir {
            Some(Some(legacy_dir)) => {
                if let Some(host_dir) = w::path::to_host(legacy_dir) {
                    if let Some(p) = find_valid(&host_dir) {
                        return (Some(p), true);
                    }
                }
            }
            Some(None) => {}
            None => {
                if let Some(cwd_host) = w::path::to_host(&w::path::cwd()) {
                    if let Some(p) = find_valid(&cwd_host) {
                        return (Some(p), true);
                    }
                }
            }
        }
        // 4. Non-builtin guest files in System32
        if w::find_builtin(norm).is_none() {
            if let Some(sys32) = w::path::to_host("C:\\Windows\\System32") {
                if let Some(p) = find_valid(&sys32) {
                    return (Some(p), true);
                }
            }
        }
        (None, true)
    }

    /// Decide where a DLL comes from using the active [`port_manifest::DllRoutingTable`]
    /// and current Win32 DLL search-path state.
    #[cfg_attr(not(test), allow(dead_code))]
    fn classify(&self, name: &str) -> Option<Source> {
        self.classify_with_opts(name, &LoadOptions::default(), 0)
    }

    fn classify_with_opts(&self, name: &str, opts: &LoadOptions, depth: u8) -> Option<Source> {
        let norm = pe_image::normalize_dll_name(name);
        if norm.starts_with("api-ms-win-") || norm.starts_with("ext-ms-win-") {
            return Some(Source::Builtin(w::canonical_dll(&norm)));
        }
        let canon_norm = w::canonical_dll(&norm);
        if w::is_native_authoritative_dll(&canon_norm) && w::find_builtin(&canon_norm).is_none() {
            log::warn!(
                "{norm} (canonical {canon_norm}): claimed by native-module binding but unavailable/disabled — refusing guest PE or offline builtin fallback"
            );
            return None;
        }
        let has_sep = name.contains('\\') || name.contains('/');
        let is_datafile = (opts.flags & w::kernel32::module::DATAFILE_LOAD_FLAGS_MASK) != 0;

        // A packaged direct store is only meaningful through our Vulkan
        // bridge. Never run a second loader from a game or DLL search path.
        // Preserve data-file lookups and fail searches that exclude System32.
        if !is_datafile
            && matches!(norm.as_str(), "vulkan-1.dll" | "vulkan_1.dll")
            && dxil_metal::vulkan_bundle::active().is_some()
        {
            let allowed = if has_sep {
                let absolute = w::path::absolute(name).to_ascii_uppercase();
                matches!(
                    absolute.rsplit_once('\\'),
                    Some(("C:\\WINDOWS\\SYSTEM32" | "C:\\WINDOWS\\SYSWOW64", _))
                )
            } else {
                let cfg = w::kernel32::module::dll_search_config();
                opts.modern_search_mask(&cfg)
                    .is_none_or(|m| m & w::kernel32::module::LOAD_LIBRARY_SEARCH_SYSTEM32 != 0)
            };
            return (allowed && canon_norm == "vulkan_1.dll")
                .then_some(Source::Builtin(canon_norm));
        }

        match self.routing.route(&norm) {
            port_manifest::DllRoute::Disabled => {
                log::info!("{norm}: disabled by DLL routing policy");
                None
            }
            port_manifest::DllRoute::Alias(target) => {
                if depth >= 4 {
                    log::warn!("{norm}: DLL alias chain exceeded depth limit at {target}");
                    return None;
                }
                self.classify_with_opts(&target, opts, depth + 1)
            }
            port_manifest::DllRoute::Builtin { provider } => {
                let target = match provider {
                    Some(p) => w::canonical_dll(&p),
                    None => w::canonical_dll(&norm),
                };
                if w::is_native_authoritative_dll(&target) && w::find_builtin(&target).is_none() {
                    log::warn!(
                        "{norm} (provider {target}): claimed by native-module binding but unavailable/disabled — refusing guest PE or offline builtin fallback"
                    );
                    return None;
                }
                if has_sep {
                    if !is_datafile && w::find_builtin(&target).is_some() {
                        return Some(Source::Builtin(target));
                    }
                    if let Some(p) = self.resolve_explicit_guest_pe(name, &norm, is_datafile) {
                        return Some(Source::GameDir(p));
                    }
                    return w::find_builtin(&target).map(|_| Source::Builtin(target));
                }
                let cfg = w::kernel32::module::dll_search_config();
                let (guest, allow_sys32) = self.search_bare_guest_pe(&norm, opts, &cfg);
                if allow_sys32 && w::find_builtin(&target).is_some() {
                    if guest.is_some() {
                        log::info!(
                            "{norm}: using builtin {target} instead of the game-dir PE (DLL routing policy)"
                        );
                    }
                    return Some(Source::Builtin(target));
                }
                guest.map(Source::GameDir)
            }
            port_manifest::DllRoute::GuestOnly => {
                if has_sep {
                    self.resolve_explicit_guest_pe(name, &norm, true).map(Source::GameDir)
                } else {
                    let cfg = w::kernel32::module::dll_search_config();
                    self.search_bare_guest_pe(&norm, opts, &cfg).0.map(Source::GameDir)
                }
            }
            port_manifest::DllRoute::Guest => {
                if has_sep {
                    if let Some(p) = self.resolve_explicit_guest_pe(name, &norm, false) {
                        return Some(Source::GameDir(p));
                    }
                    // Explicit System32/SysWOW64 path to a builtin DLL still resolves as Builtin.
                    let win_up = w::path::absolute(name).to_ascii_uppercase();
                    let in_sysdir = win_up.starts_with("C:\\WINDOWS\\SYSTEM32\\")
                        || win_up.starts_with("C:\\WINDOWS\\SYSWOW64\\");
                    if in_sysdir && w::find_builtin(&norm).is_some() {
                        let bname = if norm == "vcruntime140_1.dll" || norm.starts_with("ucrtbase") {
                            w::canonical_dll(&norm)
                        } else {
                            norm
                        };
                        return Some(Source::Builtin(bname));
                    }
                    return None;
                }
                let cfg = w::kernel32::module::dll_search_config();
                let (guest, allow_sys32) = self.search_bare_guest_pe(&norm, opts, &cfg);
                if let Some(p) = guest {
                    return Some(Source::GameDir(p));
                }
                if allow_sys32 && w::find_builtin(&norm).is_some() {
                    let bname = if norm.starts_with("api-ms-win-")
                        || norm.starts_with("ext-ms-win-")
                        || norm == "vcruntime140_1.dll"
                        || norm.starts_with("ucrtbase")
                    {
                        w::canonical_dll(&norm)
                    } else {
                        norm
                    };
                    return Some(Source::Builtin(bname));
                }
                None
            }
        }
    }

    /// Load (or reference) a DLL by name. `static_import` modules that are
    /// unknown become empty builtins (all their imports trap) instead of
    /// failing the whole process.
    pub fn load(&self, name: &str, static_import: bool) -> Result<Arc<Module>> {
        self.load_with_opts(
            name,
            &LoadOptions {
                static_import,
                ..Default::default()
            },
        )
    }

    fn load_with_opts(&self, name: &str, opts: &LoadOptions) -> Result<Arc<Module>> {
        let mut prefetched = HashMap::new();
        self.load_with_opts_cached(name, opts, &mut prefetched)
    }

    fn load_with_opts_cached(
        &self,
        name: &str,
        opts: &LoadOptions,
        prefetched: &mut HashMap<PathBuf, (Vec<u8>, (u64, u64))>,
    ) -> Result<Arc<Module>> {
        let _g = self.lock.lock();
        let norm = pe_image::normalize_dll_name(name);
        let has_sep = name.contains('\\') || name.contains('/');
        if !has_sep {
            if let Some(m) = self.find_loaded(&norm) {
                m.inc_ref();
                return Ok(m);
            }
        }
        match self.classify_with_opts(name, opts, 0) {
            Some(Source::GameDir(p)) => {
                if let Some(m) = self.find_loaded_by_host_path(&p) {
                    m.inc_ref();
                    return Ok(m);
                }
                // A child started inside System32 can have a second mount for
                // its application directory. Preserve the guest's explicit
                // path when it resolved to this file, so GetModuleHandleW
                // can find the same image by that path after LoadLibraryW.
                let win = if has_sep && w::path::to_host(name).as_ref() == Some(&p) {
                    w::path::absolute(name)
                } else {
                    w::path::to_win(&p).unwrap_or_else(|| format!("{}\\{}", self.game_win_dir, norm))
                };
                // Lifted / natively patched DLLs map at their pinned base (fail-soft: if it
                // is taken the image is relocated and those replacements stay off).
                self.load_pe_with_opts_cached(
                    &p,
                    &norm,
                    win,
                    Placement::Preferred(x86_runtime::dll_native::pinned_base(&norm)),
                    !opts.static_import && !opts.prewarm,
                    opts,
                    prefetched,
                )
            }
            Some(Source::Builtin(c)) => {
                if let Some(m) = self.find_loaded(&c) {
                    m.inc_ref();
                    return Ok(m);
                }
                self.add_builtin(&c, w::find_builtin(&c), opts.static_import)
            }
            None if opts.static_import => {
                log::warn!("{norm}: no PE in the search path and no builtin; every import from it will trap");
                self.add_builtin(&norm, None, true)
            }
            None => bail!("module {name:?} not found"),
        }
    }

    /// Map a module for `LOAD_LIBRARY_AS_DATAFILE` / `LOAD_LIBRARY_AS_DATAFILE_EXCLUSIVE` /
    /// `LOAD_LIBRARY_AS_IMAGE_RESOURCE`. Never resolves imports, never registers in `PEB->Ldr`
    /// or `modules`, and never executes TLS callbacks or `DllMain`.
    fn load_datafile(&self, name: &str, opts: &LoadOptions) -> Result<usize> {
        let _g = self.lock.lock();
        let tag: usize = if (opts.flags & w::kernel32::module::LOAD_LIBRARY_AS_IMAGE_RESOURCE) != 0 {
            2
        } else {
            1
        };
        match self.classify_with_opts(name, opts, 0) {
            Some(Source::GameDir(p)) => {
                let (data, identity) = read_image_file(&p)?;
                let pe = parse_pe_for_load(&data, &p)?;
                let h = &pe.headers;
                let size = (h.size_of_image as usize + PAGE - 1) & !(PAGE - 1);
                let base = unsafe { map_image_memory(h.image_base as usize, size, true) }
                    .ok_or_else(|| anyhow!("{}: cannot map 0x{size:x} datafile bytes", p.display()))?;
                let img = unsafe { std::slice::from_raw_parts_mut(base as *mut u8, size) };
                let hdr = (h.size_of_headers as usize).min(data.len()).min(size);
                img[..hdr].copy_from_slice(&data[..hdr]);
                for s in &pe.sections {
                    let n = (s.raw_size.min(s.mem_size()) as usize)
                        .min(data.len().saturating_sub(s.raw_offset as usize));
                    let dst = s.rva as usize;
                    if n > 0 && dst + n <= size {
                        img[dst..dst + n]
                            .copy_from_slice(&data[s.raw_offset as usize..s.raw_offset as usize + n]);
                    }
                }
                let handle = base | tag;
                self.datafile_modules.write().unwrap().push(Arc::new(DatafileModule {
                    handle,
                    base,
                    size,
                    owned_mmap: true,
                    image_identity: (tag == 2).then_some(identity),
                    refs: AtomicU32::new(1),
                }));
                log::info!("LoadLibraryEx({name:?}, datafile=0x{:x}) -> 0x{handle:x}", opts.flags);
                Ok(handle)
            }
            Some(Source::Builtin(c)) => {
                let m = if let Some(m) = self.find_loaded(&c) {
                    m
                } else {
                    self.add_builtin(&c, w::find_builtin(&c), false)?
                };
                let handle = m.base | tag;
                let mut dfs = self.datafile_modules.write().unwrap();
                if let Some(existing) = dfs.iter().find(|d| d.handle == handle) {
                    existing.refs.fetch_add(1, Ordering::Relaxed);
                } else {
                    dfs.push(Arc::new(DatafileModule {
                        handle,
                        base: m.base,
                        size: m.size,
                        owned_mmap: false,
                        image_identity: None,
                        refs: AtomicU32::new(1),
                    }));
                }
                Ok(handle)
            }
            None => bail!("datafile module {name:?} not found"),
        }
    }

    /// Create the module record for a builtin DLL. Its HMODULE is a fake PE
    /// image with a real export directory whose entries point at jump thunks
    /// to the Rust implementations (see `builtin_image`).
    fn add_builtin(
        &self,
        name: &str,
        dll: Option<&'static w::BuiltinDll>,
        pinned: bool,
    ) -> Result<Arc<Module>> {
        use crate::builtin_image as bi;
        w::hitch::heartbeat_stage(w::hitch::HeartbeatKind::LoaderMap, &format!("builtin {name}"));
        let mut exports: Vec<bi::ImageExport> = Vec::new();
        if let Some(d) = dll {
            d.initialize_data_exports();
            let mut slots: HashMap<&str, Vec<u16>> = HashMap::new();
            for &(ordinal, symbol) in d.ordinals {
                slots.entry(symbol).or_default().push(ordinal);
            }
            for e in d.image_exports() {
                let target = e.ptr.0 as usize;
                exports.push(bi::ImageExport {
                    name: (!d.is_ordinal_only(e.name)).then(|| e.name.to_string()),
                    ordinals: slots.remove(e.name).unwrap_or_default(),
                    target,
                    is_code: bi::is_host_code(target),
                });
            }
        }
        let size = bi::build(name, 0, &exports).size;
        let base = bi::map_image(size, &exports).with_context(|| BuiltinPlacementError(name.to_owned()))?;
        let img = bi::build(name, base, &exports);
        assert_eq!(img.size, size);
        if !img.unreachable_data.is_empty() {
            #[cfg(all(target_vendor = "apple", target_arch = "aarch64"))]
            return Err(anyhow!("unrepresentable data exports: {:?}", img.unreachable_data))
                .context(BuiltinPlacementError(name.to_owned()));
            #[cfg(not(all(target_vendor = "apple", target_arch = "aarch64")))]
            log::warn!(
                "{name}: data exports outside unsigned RVA range have no EAT entry (GetProcAddress still works): {:?}",
                img.unreachable_data
            );
        }
        unsafe {
            std::ptr::copy_nonoverlapping(img.bytes.as_ptr(), base as *mut u8, img.bytes.len());
            #[cfg(target_arch = "x86_64")]
            {
                libc::mprotect(base as *mut libc::c_void, img.text.0, libc::PROT_READ);
                libc::mprotect(
                    (base + img.text.0) as *mut libc::c_void,
                    img.text.1 - img.text.0,
                    libc::PROT_READ | libc::PROT_EXEC,
                );
            }
        }
        {
            use win32_rt::kernel32::memory::{PAGE_EXECUTE_READ, PAGE_READONLY};
            let mut ranges = vec![
                (base, base + img.text.0, PAGE_READONLY),
                (base + img.text.0, base + img.text.1, PAGE_EXECUTE_READ),
            ];
            if img.text.1 < size {
                ranges.push((base + img.text.1, base + size, PAGE_READONLY));
            }
            w::kernel32::memory::register_builtin_image(base, size, &ranges);
        }
        if name == "rpcrt4.dll" {
            w::misc::rpcrt4::initialize_ndr_exports(|symbol| img.by_name.get(symbol).copied());
        }
        if name == "gdi32.dll" {
            // These data cells hold callable pointers. Publish PE thunks
            // only after registering the guest image.
            if let (Some(&select), Some(&realize)) =
                (img.by_name.get("SelectPalette"), img.by_name.get("RealizePalette"))
            {
                w::misc::gdi32::initialize_palette_exports(select, realize);
            }
        }
        if let Some(slot) = img.wow64_prepare_slot {
            w::unwind::set_wow64_prepare_for_exception_slot(slot);
        }
        let win_path = format!("C:\\Windows\\System32\\{name}");
        // Materialize the synthesized builtin PE image into the virtual System32 directory
        // so code that resolves a builtin module's on-disk path (e.g. via
        // NtQueryVirtualMemory(MemoryMappedFilenameInformation) + CreateFileW) can open
        // and inspect a valid PE64 image matching the in-memory sections and exports.
        if let Some(host_p) = w::path::to_host(&win_path) {
            if let Some(parent) = host_p.parent().filter(|p| p.is_dir()) {
                let tmp = parent.join(format!(".{name}.{}.tmp", std::process::id()));
                if std::fs::write(&tmp, &img.bytes).is_ok() {
                    if std::fs::rename(&tmp, &host_p).is_err() {
                        let _ = std::fs::remove_file(&tmp);
                    }
                }
            }
        }
        let is_core = matches!(name, "ntdll.dll" | "kernel32.dll" | "kernelbase.dll");
        let m = Arc::new(Module {
            name: name.to_string(),
            win_path: win_path.clone(),
            host_path: None,
            file_identity: None,
            dll_digest: None,
            base,
            size,
            kind: Kind::Builtin {
                dll,
                by_name: img.by_name.into_iter().collect(),
                by_ordinal: img.by_ordinal.into_iter().collect(),
                thunk_names: img.thunk_names.into_iter().collect(),
            },
            tls_dir_rva: None,
            initialized: AtomicBool::new(true),
            thread_calls: AtomicBool::new(false),
            refs: AtomicU32::new(if pinned || is_core { PINNED_REF } else { 1 }),
            ldr: AtomicUsize::new(0),
        });
        let e = unsafe { teb::ldr_add_module(base, 0, size as u32, &win_path, 0) };
        unsafe { teb::ldr_mark_initialized(e) };
        m.ldr.store(e as usize, Ordering::Relaxed);
        self.modules.write().unwrap().push(m.clone());
        m.notify(true);
        log::debug!("builtin {name} at 0x{base:x}{}", if dll.is_none() { " (no implementation)" } else { "" });
        Ok(m)
    }

    /// Map a PE image, relocate it, resolve its imports (recursively loading
    /// dependencies) and queue it for initialization.
    pub fn load_pe(&self, host: &Path, norm: &str, win_path: String, force_base: Option<usize>) -> Result<Arc<Module>> {
        self.load_pe_with_opts(host, norm, win_path, Placement::Preferred(force_base), false, &LoadOptions::default())
    }

    pub(crate) fn load_static_exe(&self, host: &Path, norm: &str, win_path: String, base: usize) -> Result<Arc<Module>> {
        self.load_pe_with_opts(host, norm, win_path, Placement::StaticExe(base), false, &LoadOptions::default())
    }

    fn next_static_dll(&self, pe: &Pe<'_>, size: usize) -> Result<Option<usize>> {
        let Some(cursor) = self.static_layout.get() else { return Ok(None) };
        if !pe.headers.is_dll() || !can_move_for_static_layout(pe)? {
            return Ok(None);
        }
        let mut next = cursor.lock().unwrap();
        let base = (*next + 0xffff) & !0xffff;
        *next = base.checked_add(size)
            .filter(|&end| size != 0 && end <= 1 << 47)
            .ok_or_else(|| anyhow!("static DLL layout exceeds the guest address range"))?;
        Ok(Some(base))
    }

    /// Discover and map bundled x86-64 PE32+ plugins (`.dll`, `.pyd`, `.node`, `.ocx`)
    /// from `self.game_dir` and any manifest-declared `plugin_dirs` / `bundled_plugins`
    /// so offline `--prewarm-aot` / `--emit-static-o` precompiles them.
    ///
    /// Maps and resolves static imports ONLY — NEVER executes TLS callbacks or `DllMain`,
    /// and preserves lazy delay imports (missing optional delay-import DLLs are non-fatal).
    fn warn_skipped_non_pe32_plus_plugins(
        &self,
        primary_exe: &Path,
        plugin_dirs: &[String],
        bundled_plugins: &[String],
    ) {
        let Ok(root_canon) = std::fs::canonicalize(&self.game_dir) else {
            return;
        };
        if !root_canon.is_dir() {
            return;
        }
        let primary_canon = std::fs::canonicalize(primary_exe).ok();
        let mut visited_dirs = std::collections::HashSet::from([root_canon.clone()]);
        let mut warned = std::collections::HashSet::new();

        for rel in bundled_plugins {
            let trimmed = rel.trim();
            if trimmed.is_empty() {
                continue;
            }
            let normalized = trimmed.replace('\\', "/");
            let p = Path::new(&normalized);
            let bytes = normalized.as_bytes();
            if p.is_absolute() || (bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':') {
                continue;
            }
            let joined = self.game_dir.join(p);
            warn_non_pe32_plus_file(&joined, &root_canon, primary_canon.as_deref(), &mut warned);
        }

        for rel_dir in plugin_dirs {
            let trimmed = rel_dir.trim();
            if trimmed.is_empty() {
                continue;
            }
            let normalized = trimmed.replace('\\', "/");
            let p = Path::new(&normalized);
            let bytes = normalized.as_bytes();
            if p.is_absolute() || (bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':') {
                continue;
            }
            let joined = self.game_dir.join(p);
            if let Ok(canon) = std::fs::canonicalize(&joined) {
                if canon.starts_with(&root_canon) && canon.is_dir() && visited_dirs.insert(canon) {
                    warn_non_pe32_plus_dir(
                        &joined,
                        &root_canon,
                        primary_canon.as_deref(),
                        0,
                        &mut visited_dirs,
                        &mut warned,
                    );
                }
            }
        }

        warn_non_pe32_plus_dir(
            &self.game_dir,
            &root_canon,
            primary_canon.as_deref(),
            0,
            &mut visited_dirs,
            &mut warned,
        );
    }

    pub fn prewarm_map_bundled_plugins(
        &self,
        primary_exe: &Path,
        manifest: Option<&port_manifest::GameManifest>,
    ) -> Vec<Arc<Module>> {
        let _g = self.lock.lock();
        let plugin_dirs = manifest.map_or(&[][..], |m| m.plugin_dirs.as_slice());
        let bundled_plugins = manifest.map_or(&[][..], |m| m.bundled_plugins.as_slice());
        self.warn_skipped_non_pe32_plus_plugins(primary_exe, plugin_dirs, bundled_plugins);
        let discovered = port_manifest::discover_bundled_plugins(
            &self.game_dir,
            Some(&self.routing),
            |target| w::find_builtin(target).is_some(),
            plugin_dirs,
            bundled_plugins,
            Some(primary_exe),
        );
        let mut mapped = Vec::new();
        for host in discovered {
            if self.find_loaded_by_host_path(&host).is_some() {
                continue;
            }
            let Some(fname) = host.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            let norm = pe_image::normalize_dll_name(fname);
            let win_path = w::path::to_win(&host).unwrap_or_else(|| {
                let rel = host
                    .strip_prefix(&self.game_dir)
                    .ok()
                    .map(|r| r.to_string_lossy().replace('/', "\\"));
                match rel {
                    Some(r) if !r.is_empty() => format!("{}\\{}", self.game_win_dir, r),
                    _ => format!("{}\\{}", self.game_win_dir, norm),
                }
            });
            let opts = LoadOptions {
                flags: 0,
                extra_search_dirs: Vec::new(),
                dll_load_dir: host.parent().map(Path::to_path_buf),
                static_import: true,
                prewarm: true,
            };
            match self.load_pe_with_opts(
                &host,
                &norm,
                win_path,
                Placement::Preferred(x86_runtime::dll_native::pinned_base(&norm)),
                false,
                &opts,
            ) {
                Ok(m) => {
                    log::info!(
                        "prewarm: mapped bundled plugin {} ({}) at 0x{:x}",
                        norm,
                        host.display(),
                        m.base
                    );
                    mapped.push(m);
                }
                Err(e) => {
                    log::warn!(
                        "prewarm: skipping bundled plugin {} ({}): {e:#}",
                        norm,
                        host.display()
                    );
                }
            }
        }
        mapped
    }

    /// Reserve `PROT_NONE` virtual address windows at boot for discovered bundled plugins
    /// that already have a cached `.aot` (or static/pinned) preferred base address.
    ///
    /// Dynamic `LoadLibrary` plugins often load after the game has allocated gigabytes of
    /// heap/GPU buffers that consume the low `0x1_5000_0000..0x1_7F00_0000` window used by
    /// offline `--prewarm-aot`. Holding a zero-RAM `PROT_NONE` reservation until the plugin
    /// is loaded lets `load_pe_with_opts` upgrade it in place via `mprotect` and hit its
    /// prewarmed `.aot` cache with zero fallbacks.
    pub fn reserve_bundled_plugin_aot_slots(
        &self,
        primary_exe: &Path,
        manifest: Option<&port_manifest::GameManifest>,
    ) -> usize {
        let _g = self.lock.lock();
        let plugin_dirs = manifest.map_or(&[][..], |m| m.plugin_dirs.as_slice());
        let bundled_plugins = manifest.map_or(&[][..], |m| m.bundled_plugins.as_slice());
        let discovered = port_manifest::discover_bundled_plugins(
            &self.game_dir,
            Some(&self.routing),
            |target| w::find_builtin(target).is_some(),
            plugin_dirs,
            bundled_plugins,
            Some(primary_exe),
        );
        let mut count = 0usize;
        for host in discovered {
            if self.find_loaded_by_host_path(&host).is_some() {
                continue;
            }
            let Some(fname) = host.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            let norm = pe_image::normalize_dll_name(fname);
            if self.find_loaded(&norm).is_some() {
                continue;
            }
            let Some((_, size, is_dll)) = peek_pe_preferred_window(&host) else {
                continue;
            };
            if !is_dll {
                continue;
            }
            let Some(pref) = x86_runtime::dll_native::pinned_base(&norm)
                .or_else(|| x86_runtime::emu::exec_mem::static_aot_preferred_base(&norm))
                .or_else(|| x86_runtime::emu::aot_cached_preferred_base(&norm, size))
            else {
                continue;
            };
            if self.reserve_aot_slot(&norm, pref, size) {
                count += 1;
            }
        }
        count
    }

    pub(crate) fn adopt_aot_slot(&self, norm: &str, slot: ImageReservation) {
        self.reserved_aot_slots.lock().unwrap().entry(norm.to_string()).or_insert(slot);
    }

    fn reserve_aot_slot(&self, norm: &str, pref: usize, size: usize) -> bool {
        let mut slots = self.reserved_aot_slots.lock().unwrap();
        if slots.contains_key(norm) {
            return false;
        }
        let slot = match ImageReservation::try_reserve(pref, size) {
            Ok(slot) => slot,
            Err(actual) => {
                log::debug!(
                    "loader: could not reserve cached AOT slot for {norm} at 0x{pref:x}+0x{size:x} (got 0x{actual:x})"
                );
                return false;
            }
        };
        slots.insert(norm.to_string(), slot);
        log::debug!("loader: reserved cached AOT slot for {norm} at 0x{pref:x}-0x{:x}", pref + size);
        true
    }

    fn take_reserved_aot_slot(&self, norm: &str, pref: usize, size: usize) -> Option<usize> {
        let slot = self.reserved_aot_slots.lock().unwrap().remove(norm)?;
        slot.activate(pref, size)
    }

    /// Verify before mapping that every static dependency DLL of `pe` (recursively for
    /// guest PE dependencies) exists either as an already-loaded module, on disk in the
    /// active DLL search path, or as a builtin. Matches Windows `LoadLibrary` returning
    /// `ERROR_MOD_NOT_FOUND` when an optional plugin DLL imports an unavailable dependency.
    fn check_strict_deps(
        &self,
        norm: &str,
        pe: &Pe<'_>,
        dep_opts: &LoadOptions,
        seen: &mut std::collections::HashSet<String>,
        prefetched: &mut HashMap<PathBuf, (Vec<u8>, (u64, u64))>,
    ) -> Result<()> {
        for imp in pe.imports()? {
            let dep_norm = pe_image::normalize_dll_name(&imp.dll);
            if !seen.insert(dep_norm.clone()) || self.find_loaded(&dep_norm).is_some() {
                continue;
            }
            match self.classify_with_opts(&imp.dll, dep_opts, 0) {
                Some(Source::Builtin(_)) => {}
                Some(Source::GameDir(dep_path)) => {
                    if prefetched.contains_key(&dep_path) {
                        continue;
                    }
                    let (dep_data, dep_identity) = read_image_file(&dep_path)
                        .with_context(|| format!("{norm}: reading dependency {}", dep_path.display()))?;
                    let dep_pe = parse_pe_for_load(&dep_data, &dep_path)
                        .with_context(|| format!("{norm}: dependency {}", dep_path.display()))?;
                    self.check_strict_deps(&dep_norm, &dep_pe, dep_opts, seen, prefetched)?;
                    prefetched.insert(dep_path, (dep_data, dep_identity));
                }
                None => bail!("{norm}: missing required dependency DLL {:?}", imp.dll),
            }
        }
        Ok(())
    }

    fn load_pe_with_opts(
        &self,
        host: &Path,
        norm: &str,
        win_path: String,
        placement: Placement,
        strict_deps: bool,
        opts: &LoadOptions,
    ) -> Result<Arc<Module>> {
        let mut prefetched = HashMap::new();
        self.load_pe_with_opts_cached(
            host,
            norm,
            win_path,
            placement,
            strict_deps,
            opts,
            &mut prefetched,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn load_pe_with_opts_cached(
        &self,
        host: &Path,
        norm: &str,
        win_path: String,
        placement: Placement,
        strict_deps: bool,
        opts: &LoadOptions,
        prefetched: &mut HashMap<PathBuf, (Vec<u8>, (u64, u64))>,
    ) -> Result<Arc<Module>> {
        let (data, identity) = match prefetched.remove(host) {
            Some(cached) => cached,
            None => read_image_file(host)?,
        };
        let host_canon = std::fs::canonicalize(host).unwrap_or_else(|_| host.to_path_buf());
        self.load_pe_from_bytes(
            host,
            host_canon,
            data,
            identity,
            norm,
            win_path,
            placement,
            strict_deps,
            opts,
            prefetched,
            false,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn load_pe_from_bytes(
        &self,
        host: &Path,
        host_canon: PathBuf,
        data: Vec<u8>,
        identity: (u64, u64),
        norm: &str,
        win_path: String,
        placement: Placement,
        strict_deps: bool,
        opts: &LoadOptions,
        prefetched: &mut HashMap<PathBuf, (Vec<u8>, (u64, u64))>,
        compute_digest: bool,
    ) -> Result<Arc<Module>> {
        use w::kernel32::module::*;

        w::hitch::heartbeat_stage(w::hitch::HeartbeatKind::LoaderMap, &format!("map {norm}"));
        #[cfg(all(feature = "cli", target_os = "macos"))]
        let hooks = crate::pspc::image_hooks(norm, &host_canon, &data)?;
        #[cfg(not(all(feature = "cli", target_os = "macos")))]
        let hooks = &[];
        let pe = parse_pe_for_load(&data, host)?;
        let h = &pe.headers;
        let dont_resolve = (opts.flags & DONT_RESOLVE_DLL_REFERENCES) != 0;

        let mut dep_opts = LoadOptions {
            flags: opts.flags & !(DONT_RESOLVE_DLL_REFERENCES | DATAFILE_LOAD_FLAGS_MASK),
            extra_search_dirs: opts.extra_search_dirs.clone(),
            dll_load_dir: opts.dll_load_dir.clone(),
            static_import: true,
            prewarm: opts.prewarm,
        };
        let propagate_own_dir = opts.prewarm
            || (opts.flags & (LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_WITH_ALTERED_SEARCH_PATH)) != 0;
        if propagate_own_dir {
            if let Some(parent) = host.parent() {
                dep_opts.dll_load_dir = Some(parent.to_path_buf());
            }
        }

        if !dont_resolve && strict_deps && h.is_dll() {
            let mut seen = std::collections::HashSet::from([norm.to_string()]);
            self.check_strict_deps(norm, &pe, &dep_opts, &mut seen, prefetched)?;
        }
        let size = (h.size_of_image as usize + PAGE - 1) & !(PAGE - 1);
        let (pref, may_move) = match placement {
            Placement::StaticExe(base) => {
                validate_static_exe(&pe, base, size)?;
                (base, false)
            }
            Placement::Preferred(force_base) => {
                let pinned = force_base.or_else(|| x86_runtime::emu::exec_mem::static_aot_preferred_base(norm));
                if let Some(base) = pinned {
                    (base, !h.relocs_stripped())
                } else if let Some(base) = self.next_static_dll(&pe, size)? {
                    (base, false)
                } else {
                    let base = x86_runtime::emu::aot_cached_preferred_base(norm, size)
                        .unwrap_or(h.image_base as usize);
                    (base, !h.relocs_stripped())
                }
            }
        };
        let base = self
            .take_reserved_aot_slot(norm, pref, size)
            .or_else(|| unsafe { map_image_memory(pref, size, may_move) })
            .ok_or_else(|| anyhow!("{norm}: cannot map 0x{size:x} bytes (preferred 0x{pref:x})"))?;
        if matches!(placement, Placement::StaticExe(_)) && base >= 0x1_8000_0000 {
            // Keep movable imports near this high macOS image. Large linked
            // runners and early host allocations can consume the low DLL slots.
            let _ = self.static_layout.set(Mutex::new(base + size));
        }
        let img = unsafe { std::slice::from_raw_parts_mut(base as *mut u8, size) };
        // Headers + sections.
        let hdr = (h.size_of_headers as usize).min(data.len()).min(size);
        img[..hdr].copy_from_slice(&data[..hdr]);
        let mut exec_ranges = Vec::new();
        for s in &pe.sections {
            let n = (s.raw_size.min(s.mem_size()) as usize).min(data.len().saturating_sub(s.raw_offset as usize));
            let dst = s.rva as usize;
            if n > 0 && dst + n <= size {
                img[dst..dst + n].copy_from_slice(&data[s.raw_offset as usize..s.raw_offset as usize + n]);
            }
            if s.is_exec() {
                let end = s.rva.saturating_add(s.mem_size().max(s.raw_size));
                if end > s.rva {
                    exec_ranges.push((s.rva, end));
                }
            }
        }
        let delta = base as i64 - h.image_base as i64;
        if delta != 0 {
            let relocs = pe.relocations()?;
            let n = pe_image::apply_relocations(img, &relocs, delta)?;
            // Keep OptionalHeader.ImageBase consistent with the actual base.
            let e_lfanew = u32::from_le_bytes(img[0x3C..0x40].try_into().unwrap()) as usize;
            img[e_lfanew + 24 + 24..e_lfanew + 24 + 32].copy_from_slice(&(base as u64).to_le_bytes());
            log::info!("{norm}: relocated 0x{:x} -> 0x{base:x} ({n} fixups)", h.image_base);
        }
        if !dont_resolve && !opts.prewarm {
            init_security_cookie(base, size, &pe, norm);
        }
        let exports = pe.exports().unwrap_or_default();
        let mut pdata = pe.runtime_functions().unwrap_or_default();
        pdata.sort_by_key(|f| f.begin_rva);
        let raw_tls_dir = pe.headers.dir(IMAGE_DIRECTORY_ENTRY_TLS);
        let tls_dir_rva = (!dont_resolve
            && raw_tls_dir.rva != 0
            && (raw_tls_dir.rva as usize).saturating_add(40) <= size)
            .then_some(raw_tls_dir.rva);
        let tls = tls_dir_rva.and_then(|rva| {
            let off = rva as usize;
            let start_va = u64::from_le_bytes(img[off..off + 8].try_into().unwrap());
            let end_va = u64::from_le_bytes(img[off + 8..off + 16].try_into().unwrap());
            let index_va = u64::from_le_bytes(img[off + 16..off + 24].try_into().unwrap()) as usize;
            let zero_fill = u32::from_le_bytes(img[off + 32..off + 36].try_into().unwrap()) as usize;
            let characteristics = u32::from_le_bytes(img[off + 36..off + 40].try_into().unwrap());
            // Callbacks-only TLS directories can leave `AddressOfIndex == 0`: never dereference
            // address 0 or allocate a static TLS slot in that case.
            if index_va == 0
                || index_va < base
                || index_va.saturating_add(4) > base.saturating_add(size)
            {
                return None;
            }
            let idx = self.next_tls.fetch_add(1, Ordering::Relaxed);
            let align_bits = (characteristics >> 20) & 0xF;
            let align = if align_bits == 0 { 16 } else { (1usize << (align_bits - 1)).max(16) };
            unsafe { std::ptr::write_unaligned(index_va as *mut u32, idx) };
            let raw_len = end_va.saturating_sub(start_va) as usize;
            let (template_va, template_len) = if raw_len > 0
                && start_va != 0
                && (start_va as usize) >= base
                && (start_va as usize).saturating_add(raw_len) <= base.saturating_add(size)
            {
                (start_va as usize, raw_len)
            } else {
                (0, 0)
            };
            Some(Tls {
                index: idx,
                template_va,
                template_len,
                zero_fill,
                align,
            })
        });
        let entry = if h.entry_rva != 0 { base + h.entry_rva as usize } else { 0 };
        let initial_refs = if !h.is_dll() || opts.static_import { PINNED_REF } else { 1 };
        let m = Arc::new(Module {
            name: norm.to_string(),
            win_path: win_path.clone(),
            host_path: Some(host_canon),
            file_identity: Some(identity),
            dll_digest: (compute_digest
                && h.is_dll()
                && !dont_resolve
                && !opts.prewarm
                && data.len() <= u32::MAX as usize)
                .then(|| w::misc::bcrypt::Digest::Sha256.hash(&data)),
            base,
            size,
            kind: Kind::Pe {
                exports,
                hooks,
                pdata,
                tls,
                entry,
                is_dll: h.is_dll(),
                exec_ranges,
            },
            tls_dir_rva,
            initialized: AtomicBool::new(dont_resolve),
            thread_calls: AtomicBool::new(!dont_resolve),
            refs: AtomicU32::new(initial_refs),
            ldr: AtomicUsize::new(0),
        });
        let tls_index = match &m.kind {
            Kind::Pe { tls: Some(t), .. } => t.index as u16,
            _ => 0,
        };
        let e = unsafe { teb::ldr_add_module(base, entry, size as u32, &win_path, tls_index) };
        m.ldr.store(e as usize, Ordering::Relaxed);
        // Register before resolving imports so cycles terminate.
        self.modules.write().unwrap().push(m.clone());
        if !h.is_dll() {
            let _ = self.exe.set(m.clone());
            // Real Windows processes always map ntdll, kernel32, and kernelbase
            // right after the main executable in PEB->Ldr before static imports.
            for core in ["ntdll.dll", "kernel32.dll", "kernelbase.dll"] {
                let _ = self.load(core, false);
            }
        }
        log::info!(
            "mapped {norm} at 0x{base:x}-0x{:x}{}{}",
            base + size,
            if tls_index != 0 || matches!(&m.kind, Kind::Pe { tls: Some(_), .. }) { format!(" (TLS index {tls_index})") } else { String::new() },
            if dont_resolve { " (DONT_RESOLVE_DLL_REFERENCES)" } else { "" }
        );
        if !dont_resolve {
            if h.is_dll() && !std::env::var("AW2_DLL_NATIVE").is_ok_and(|v| v == "0") {
                let n = unsafe { x86_runtime::dll_native::install(norm, base, size) };
                if n != 0 {
                    log::info!("{norm}: {n} native leaf replacement(s)");
                }
            }

            // Imports (delay imports stay strictly lazy: the image's own delay-load helper
            // calls LoadLibrary/GetProcAddress when first used).
            for imp in pe.imports()? {
                let dep = self.load_with_opts_cached(&imp.dll, &dep_opts, prefetched)?;
                for ent in &imp.entries {
                    let addr = self.resolve_import(&dep, &imp.dll, &ent.name, norm);
                    unsafe { std::ptr::write_unaligned((base + ent.iat_rva as usize) as *mut u64, addr as u64) };
                }
            }
            // Exports that only `jmp [IAT]` now dispatch straight to their bound import.
            if h.is_dll() && !std::env::var("AW2_DLL_NATIVE").is_ok_and(|v| v == "0") {
                unsafe { x86_runtime::dll_native::imports_bound(norm, base, size) };
            }
            // AOT translation cache / JIT profile: the image is relocated and import-bound
            // (caches are loaded at the next `run_init_since`, see `x86_runtime::emu::aot_activate`).
            x86_runtime::emu::aot_module_mapped(norm, base, size);
        }

        // Section protections. Under Rosetta the host page size is 4 KB, the
        // same as the PE section alignment. On native Apple Silicon (`aarch64`)
        // the host page size is 16 KB (`0x4000`) and mapped PE sections are read/written
        // as guest data rather than executed directly as ARM64 code, so keep host pages RW
        // while recording exact 4 KB Windows section protections in `register_image`.
        let mut ranges = Vec::new();
        #[cfg(target_arch = "x86_64")]
        unsafe {
            libc::mprotect(base as *mut libc::c_void, hdr.max(PAGE), libc::PROT_READ);
        }
        for s in &pe.sections {
            let start = base + s.rva as usize;
            let len = (s.mem_size() as usize + PAGE - 1) & !(PAGE - 1);
            if len == 0 {
                continue;
            }
            let mut ch = s.characteristics;
            if ch & IMAGE_SCN_MEM_DISCARDABLE != 0 && ch & (IMAGE_SCN_MEM_READ | IMAGE_SCN_MEM_WRITE) == 0 {
                ch |= IMAGE_SCN_MEM_READ;
            }
            #[cfg(target_arch = "x86_64")]
            unsafe {
                libc::mprotect(start as *mut libc::c_void, len, host_prot(ch));
            }
            #[cfg(not(target_arch = "x86_64"))]
            let _ = host_prot(ch);
            ranges.push((start, start + len, win_prot(ch)));
        }
        w::kernel32::memory::register_image(base, size, &ranges);

        if let Kind::Pe { tls: Some(_), .. } = &m.kind {
            self.tls_modules.write().unwrap().push(m.clone());
            // Threads that already exist get a block too (runtime LoadLibrary).
            for t in w::thread::all_tebs() {
                unsafe { self.tls_add_block(t, &m) };
            }
        }
        if !dont_resolve {
            let seq = self.pending_seq.fetch_add(1, Ordering::Relaxed);
            self.pending_init.lock().unwrap().push((seq, m.clone()));
        } else {
            m.notify(true);
        }
        Ok(m)
    }

    /// True if exported address `addr` on `m` refers to executable code rather than
    /// exported data (used to ensure `--trace` never wraps data exports in a code thunk).
    fn is_code_export(m: &Module, addr: usize) -> bool {
        match &m.kind {
            Kind::Pe { exec_ranges, .. } => {
                if addr < m.base || addr >= m.base + m.size {
                    return crate::builtin_image::is_host_code(addr);
                }
                let rva = (addr - m.base) as u32;
                exec_ranges.iter().any(|&(s, e)| rva >= s && rva < e)
            }
            Kind::Builtin { thunk_names, .. } => {
                thunk_names.contains_key(&addr) || crate::builtin_image::is_host_code(addr)
            }
        }
    }

    /// Resolve one import to an address (implementation, forwarder target,
    /// or a trap thunk). Wraps code imports in a trace thunk with `--trace`,
    /// while preserving exact data-export addresses.
    fn resolve_import(&self, dep: &Arc<Module>, dll: &str, name: &ImportName, importer: &str) -> usize {
        let pname = match name {
            ImportName::Name { name, .. } => ProcName::Name(name.as_str()),
            ImportName::Ordinal(o) => ProcName::Ordinal(*o),
        };
        match self.proc_address(dep, pname, 0) {
            Some(a) => {
                if Self::is_code_export(dep, a) {
                    self.maybe_trace(dll, &name.to_string(), importer, a)
                } else {
                    a
                }
            }
            None => {
                self.traps.fetch_add(1, Ordering::Relaxed);
                self.unresolved.lock().unwrap().insert(format!("{}!{name}", dep.name));
                log::debug!("unresolved import {dll}!{name} (by {importer}) -> trap");
                thunks::trap_thunk(&dep.name, &name.to_string(), importer)
            }
        }
    }

    fn maybe_trace(&self, dll: &str, name: &str, importer: &str, target: usize) -> usize {
        if !self.trace {
            return target;
        }
        let key = (pe_image::normalize_dll_name(dll), name.to_string());
        let mut c = self.trace_cache.lock().unwrap();
        *c.entry(key).or_insert_with(|| thunks::trace_thunk(dll, name, importer, target))
    }

    /// Resolve an exported function on `m` by name or `#ordinal`.
    pub fn resolve_export(&self, m: &Arc<Module>, spec: &str) -> Option<usize> {
        if let Some(ord_str) = spec.strip_prefix('#') {
            let ord: u16 = ord_str.parse().ok()?;
            self.proc_address(m, ProcName::Ordinal(ord), 0)
        } else {
            self.proc_address(m, ProcName::Name(spec), 0)
        }
    }

    /// List all direct RVA exports on a PE module as `(ordinal, name, address)`.
    pub fn export_list(&self, m: &Arc<Module>) -> Vec<(u32, String, usize)> {
        let Kind::Pe { exports, .. } = &m.kind else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for e in &exports.entries {
            if let ExportTarget::Rva(rva) = e.target {
                let name = e
                    .name
                    .clone()
                    .unwrap_or_else(|| format!("#{}", e.ordinal));
                out.push((e.ordinal, name, m.base + rva as usize));
            }
        }
        out
    }

    /// Export lookup on a loaded module, following forwarders.
    fn proc_address(&self, m: &Arc<Module>, name: ProcName<'_>, depth: u32) -> Option<usize> {
        if depth > 8 {
            log::error!("forwarder chain too deep at {}!{name}", m.name);
            return None;
        }
        match &m.kind {
            Kind::Builtin { dll: None, .. } => None,
            Kind::Builtin { dll: Some(dll), by_name, by_ordinal, .. } => match name {
                ProcName::Name(n) => by_name.get(n).copied().or_else(|| w::lookup(&m.name, n).map(|p| p as usize)),
                ProcName::Ordinal(o) => by_ordinal
                    .get(&o)
                    .copied()
                    .or_else(|| {
                        dll.ordinals
                            .iter()
                            .find(|(ord, _)| *ord == o)
                            .and_then(|(_, n)| by_name.get(*n).copied())
                    })
                    .or_else(|| w::lookup_ordinal(&m.name, o).map(|p| p as usize)),
            },
            Kind::Pe { exports, hooks, .. } => {
                // Native arm64: the game's own vcruntime140.dll is x86 code that would run in
                // the interpreter. Its pure mem* routines are the hottest guest entry points
                // (every memcpy from game code), so serve them from host implementations.
                #[cfg(not(target_arch = "x86_64"))]
                if let ProcName::Name(n) = name {
                    if m.name == "vcruntime140.dll"
                        && matches!(
                            n,
                            "memcpy"
                                | "memmove"
                                | "memset"
                                | "memcmp"
                                | "memchr"
                                | "strchr"
                                | "strstr"
                                | "wcsrchr"
                                | "wcsstr"
                        )
                    {
                        if let Some(p) = w::lookup("msvcrt.dll", n) {
                            return Some(p as usize);
                        }
                    }
                    if m.name == "msvcp140.dll" && n == "_Thrd_yield" {
                        if let Some(p) = w::lookup("kernel32.dll", "SwitchToThread") {
                            return Some(p as usize);
                        }
                    }
                }
                self.pe_proc_address(m.base, exports, hooks, name, depth)
            }
        }
    }

    fn pe_proc_address(
        &self,
        base: usize,
        exports: &Exports,
        hooks: &[w::Export],
        name: ProcName<'_>,
        depth: u32,
    ) -> Option<usize> {
        // Resolve the real export first. Hooks must agree for names and ordinals
        // and must never create missing exports or shadow forwarders.
        let e = match name {
            ProcName::Name(n) => exports.by_name(n),
            ProcName::Ordinal(o) => exports.by_ordinal(o as u32),
        }?;
        match &e.target {
            ExportTarget::Rva(r) => {
                if let Some(hook) = hooks.iter().find(|h| Some(h.name) == e.name.as_deref()) {
                    return Some(hook.ptr.0 as usize);
                }
                Some(base + *r as usize)
            }
            ExportTarget::Forwarder(f) => {
                let (dll, sym) = f.split_once('.')?;
                let dep = self.load(dll, true).ok()?;
                if let Some(o) = sym.strip_prefix('#') {
                    self.proc_address(&dep, ProcName::Ordinal(o.parse().ok()?), depth + 1)
                } else {
                    self.proc_address(&dep, ProcName::Name(sym), depth + 1)
                }
            }
        }
    }

    // -----------------------------------------------------------------------
    // Initialization
    // -----------------------------------------------------------------------

    /// Run TLS callbacks + DllMain(PROCESS_ATTACH) for every module queued by
    /// `load_pe`, in dependency order. The exe is skipped (see `run_exe`).
    /// Returns false if a DllMain failed.
    pub fn run_pending_init(&self, static_load: bool) -> bool {
        self.run_init_since(0, static_load)
    }

    /// Current pending-init sequence number (see `run_init_since`).
    pub fn pending_mark(&self) -> u64 {
        self.pending_seq.load(Ordering::Relaxed)
    }

    /// Remove a module that failed `DllMain(PROCESS_ATTACH)` (and any uninitialized
    /// dependents mapped with it) from `modules`, `tls_modules`, and `PEB->Ldr`.
    fn rollback_failed_module(&self, m: &Arc<Module>) {
        let attached = m.initialized.swap(false, Ordering::AcqRel);
        self.detach_order.lock().unwrap().retain(|x| !Arc::ptr_eq(x, m));
        let live = m.refs.swap(0, Ordering::AcqRel) != 0;
        self.modules.write().unwrap().retain(|x| !Arc::ptr_eq(x, m));
        self.tls_modules.write().unwrap().retain(|x| !Arc::ptr_eq(x, m));
        let e = m.ldr.swap(0, Ordering::AcqRel);
        if e != 0 {
            let entry = e as *mut teb::LdrEntry;
            unsafe {
                unlink_list_entry(&raw mut (*entry).in_load_order);
                unlink_list_entry(&raw mut (*entry).in_memory_order);
                unlink_list_entry(&raw mut (*entry).in_init_order);
            }
        }
        if attached && live {
            m.notify(false);
        }
    }

    /// Initialize pending DLLs queued at or after `mark`.
    pub fn run_init_since(&self, mark: u64, static_load: bool) -> bool {
        let _g = self.lock.lock();
        // AOT translation caches of the images mapped since the last call (before any
        // DllMain runs; the AW2 registry is applied by now).
        x86_runtime::emu::aot_activate();
        let mut initialized_here: Vec<Arc<Module>> = Vec::new();
        loop {
            let next = {
                let mut p = self.pending_init.lock().unwrap();
                let i = p.iter().position(|(seq, m)| *seq >= mark && m.is_dll());
                i.map(|i| p.remove(i).1)
            };
            let Some(m) = next else { return true };
            if m.initialized.swap(true, Ordering::AcqRel) {
                continue;
            }
            w::hitch::heartbeat_stage(
                w::hitch::HeartbeatKind::LoaderDllInit,
                &format!("DllMain({})", m.name),
            );
            m.notify(true);
            let _active = unsafe { w::ntdll::activate_module(m.base) };
            let reserved = if static_load { 1usize } else { 0 };
            m.call_tls_callbacks(DLL_PROCESS_ATTACH);
            let entry = m.entry();
            if entry != 0 {
                log::info!("{}: DllMain(PROCESS_ATTACH)", m.name);
                let ok = unsafe { call_dll_entry(entry, m.base, DLL_PROCESS_ATTACH, reserved) };
                if ok == 0 {
                    log::error!("{}: DllMain(PROCESS_ATTACH) returned FALSE", m.name);
                    // Drain any remaining uninitialized modules mapped in this load batch.
                    let remaining: Vec<Arc<Module>> = {
                        let mut p = self.pending_init.lock().unwrap();
                        let mut drained = Vec::new();
                        let mut idx = 0;
                        while idx < p.len() {
                            if p[idx].0 >= mark && p[idx].1.is_dll() {
                                drained.push(p.remove(idx).1);
                            } else {
                                idx += 1;
                            }
                        }
                        drained
                    };
                    if !static_load {
                        for prev in initialized_here.iter().rev() {
                            if prev.entry() != 0 {
                                unsafe { call_dll_entry(prev.entry(), prev.base, DLL_PROCESS_DETACH, 0) };
                            }
                            prev.call_tls_callbacks(DLL_PROCESS_DETACH);
                        }
                        for prev in &initialized_here {
                            self.rollback_failed_module(prev);
                        }
                    }
                    self.rollback_failed_module(&m);
                    for rem in &remaining {
                        self.rollback_failed_module(rem);
                    }
                    return false;
                }
                log::debug!("{}: DllMain done", m.name);
            }
            // V8 9.4 `--jitless` injection: honor manifest/plugin `v8_jitless` default and
            // `PORT_V8_JITLESS` / `AW2_V8_JITLESS` environment overrides (including `=0` opt-out).
            if m.name == "v8.dll" && self.should_apply_v8_jitless() {
                self.apply_v8_jitless(&m);
            }
            let e = m.ldr.load(Ordering::Relaxed);
            if e != 0 {
                unsafe { teb::ldr_mark_initialized(e as *mut teb::LdrEntry) };
            }
            self.detach_order.lock().unwrap().push(m.clone());
            initialized_here.push(m);
        }
    }

    fn should_apply_v8_jitless(&self) -> bool {
        let env_val = std::env::var("PORT_V8_JITLESS")
            .or_else(|_| std::env::var("AW2_V8_JITLESS"))
            .ok();
        should_apply_v8_jitless_with(self.v8_jitless, env_val.as_deref())
    }

    /// Default (`v8_jitless = true` or `PORT_V8_JITLESS=1`, unless disabled with `=0`): pass
    /// `--jitless` to the game's V8 (9.4.146.24) through its exported
    /// `v8::V8::SetFlagsFromString(const char*, size_t)`, after v8.dll's DllMain and before
    /// cohtml calls `v8::V8::Initialize`. `V8::InitializeOncePerProcessImpl` then runs
    /// `FlagList::EnforceFlagImplications` (no-opt, no-sparkplug, regexp_interpret_all,
    /// no-write_code_using_rwx, ...) and disables `expose_wasm`. In jitless mode V8 commits its
    /// code space RW/R only and reserves no code range, so it never makes guest pages executable
    /// and generates no x86 code for the runtime JIT. This build has no flag freezing.
    fn apply_v8_jitless(&self, m: &Arc<Module>) {
        let set_flags = self.resolve_export(m, V8_SET_FLAGS_FROM_STRING);
        let flag = self.resolve_export(m, V8_FLAG_JITLESS);
        let (Some(set_flags), Some(flag)) = (set_flags, flag) else {
            log::warn!(
                "v8.dll: {V8_SET_FLAGS_FROM_STRING} or {V8_FLAG_JITLESS} is not exported; --jitless not applied"
            );
            return;
        };
        let arg: &'static [u8] = V8_JITLESS_ARG;
        unsafe { call_guest_ptr_len(set_flags, arg.as_ptr() as usize, arg.len()) };
        let v = unsafe { std::ptr::read_volatile(flag as *const u8) };
        if v == 1 {
            log::info!("v8.dll: --jitless applied via v8::V8::SetFlagsFromString (FLAG_jitless=1, AW2_V8_JITLESS)");
        } else {
            log::warn!("v8.dll: SetFlagsFromString(\"--jitless\") left FLAG_jitless={v}; --jitless not applied");
        }
    }

    /// Exe TLS callbacks (PROCESS_ATTACH) then the entry point. Runs on the
    /// initial Windows thread.
    pub fn run_exe(&self) -> u32 {
        let exe = self.exe.get().expect("no exe mapped").clone();
        self.pending_init.lock().unwrap().retain(|(_, m)| !Arc::ptr_eq(m, &exe));
        exe.initialized.store(true, Ordering::Release);
        // Windows `ntdll!LdrpInitializeProcess` invokes `NtTestAlert` after
        // static DLL initialization (`DllMain(PROCESS_ATTACH)`), delivering any
        // APCs queued onto the startup thread (e.g., `overwatch_loader.dll`'s
        // `QueueUserAPC` unpacker callback) before running exe entry code.
        if w::thread::has_pending_apc() {
            log::info!("draining pending startup thread APCs (NtTestAlert)");
            w::thread::run_pending_apcs();
        }
        exe.call_tls_callbacks(DLL_PROCESS_ATTACH);
        self.detach_order.lock().unwrap().push(exe.clone());
        if w::thread::has_pending_apc() {
            log::info!("draining pending post-TLS APCs (NtTestAlert)");
            w::thread::run_pending_apcs();
        }
        let entry = exe.entry();
        w::hitch::heartbeat_stage(
            w::hitch::HeartbeatKind::LoaderEntry,
            &format!("entry {}", exe.name),
        );
        log::info!("calling exe entry point {}", w::symbolize(entry));
        #[cfg(target_arch = "x86_64")]
        {
            let f: unsafe extern "win64" fn(usize) -> u32 = unsafe { std::mem::transmute(entry) };
            // mainCRTStartup ignores its argument (PEB on real Windows).
            unsafe { f(teb::peb() as usize) }
        }
        #[cfg(not(target_arch = "x86_64"))]
        {
            unsafe { x86_runtime::exe::call_va8(entry as u64, teb::peb() as u64, 0, 0, 0, 0, 0, 0, 0) as u32 }
        }
    }

    // -----------------------------------------------------------------------
    // Static TLS
    // -----------------------------------------------------------------------

    unsafe fn tls_add_block(&self, t: *mut u8, m: &Module) {
        let Kind::Pe { tls: Some(tls), .. } = &m.kind else { return };
        let mut arr = teb::field::<usize>(t, teb::off::TLS_POINTER) as *mut *mut u8;
        if arr.is_null() {
            arr = libc::calloc(TLS_ARRAY_CAP, 8) as *mut *mut u8;
            teb::set_field(t, teb::off::TLS_POINTER, arr as usize);
            if t == teb::current_raw() {
                teb::set_tls_pointer(t, arr);
            }
        }
        if tls.index as usize >= TLS_ARRAY_CAP {
            log::error!("TLS index {} exceeds capacity {TLS_ARRAY_CAP}", tls.index);
            return;
        }
        let total = (tls.template_len + tls.zero_fill).max(8);
        let mut p: *mut libc::c_void = std::ptr::null_mut();
        let rc = libc::posix_memalign(&mut p, tls.align, total);
        if rc != 0 || p.is_null() {
            log::error!("TLS block allocation failed (size={total}, align={})", tls.align);
            return;
        }
        let p = p as *mut u8;
        if tls.template_len > 0 && tls.template_va != 0 {
            std::ptr::copy_nonoverlapping(tls.template_va as *const u8, p, tls.template_len);
        }
        std::ptr::write_bytes(p.add(tls.template_len), 0, total - tls.template_len);
        *arr.add(tls.index as usize) = p;
    }

    // -----------------------------------------------------------------------
    // Symbolization
    // -----------------------------------------------------------------------

    pub fn symbolize_addr(&self, addr: usize) -> String {
        if let Some((dll, name)) = w::builtin_name_for(addr) {
            return format!("{dll}!{name} [builtin]");
        }
        if let Some(page) = self.wsa_ext_thunks.get() {
            if let Some(name) = page.symbol_for(addr) {
                return format!("{name} [wsa ext thunk]");
            }
        }
        if let Some(m) = self.module_at(addr) {
            if let Kind::Builtin { thunk_names, .. } = &m.kind {
                if let Some(n) = thunk_names.get(&(addr & !(crate::builtin_image::THUNK_SIZE - 1))) {
                    return format!("{}!{n} [builtin thunk]", m.name);
                }
            }
            let rva = (addr - m.base) as u32;
            let mut s = format!("{}+0x{rva:x}", m.name);
            if let Kind::Pe { exports, .. } = &m.kind {
                let sym = crate::symbols::get().and_then(|t| t.for_image(&m.name)).and_then(|t| t.lookup(rva).map(|h| h.to_string()));
                if sym.is_none() {
                    if let Some((n, off)) = exports.nearest(rva) {
                        if off < 0x10000 {
                            s.push_str(&format!(" ({n}+0x{off:x})"));
                        }
                    }
                }
                if !m.is_dll() {
                    s.push_str(&format!(
                        " [va 0x{:x}]",
                        x86_runtime::exe::preferred_base() + rva as u64
                    ));
                }
                if let Some(name) = sym {
                    s.push(' ');
                    s.push_str(&name);
                }
            }
            return s;
        }
        // Host code (the loader binary / win32-rt / system libraries).
        // Cache `dladdr` + demangling results so hitch reports don't repeatedly
        // linear-scan the Mach-O symbol table.
        static HOST_SYM_CACHE: std::sync::OnceLock<Mutex<HashMap<usize, String>>> =
            std::sync::OnceLock::new();
        let cache = HOST_SYM_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
        if let Some(cached) = cache.lock().unwrap().get(&addr).cloned() {
            return cached;
        }
        let resolved = unsafe {
            let mut info: libc::Dl_info = std::mem::zeroed();
            if libc::dladdr(addr as *const libc::c_void, &mut info) != 0 && !info.dli_sname.is_null() {
                let n = std::ffi::CStr::from_ptr(info.dli_sname).to_string_lossy();
                let lib = if info.dli_fname.is_null() {
                    String::new()
                } else {
                    let f = std::ffi::CStr::from_ptr(info.dli_fname).to_string_lossy();
                    format!("{}!", f.rsplit('/').next().unwrap_or(&f))
                };
                format!(
                    "0x{addr:x} [host {lib}{}+0x{:x}]",
                    crate::symbols::demangle(&n),
                    addr - info.dli_saddr as usize
                )
            } else {
                format!("0x{addr:x}")
            }
        };
        cache.lock().unwrap().insert(addr, resolved.clone());
        resolved
    }
}

/// `v8::V8::SetFlagsFromString(const char*, size_t)` (the overload cohtml imports).
const V8_SET_FLAGS_FROM_STRING: &str = "?SetFlagsFromString@V8@v8@@SAXPEBD_K@Z";
/// `bool v8::internal::FLAG_jitless` (exported data, .bss of v8.dll).
const V8_FLAG_JITLESS: &str = "?FLAG_jitless@internal@v8@@3_NA";
/// Argument for `SetFlagsFromString`. V8 copies it into its own buffer before parsing.
static V8_JITLESS_ARG: &[u8] = b"--jitless";

/// `AW2_V8_JITLESS`: on by default (unset or anything else); `0`/`false`/`off`/`no` disables
/// (A/B only). Jitless removes V8's run-time generated x86 code (A/B jl1: fps-neutral at
/// 1280x720 render, errors 0, black 0%).
fn v8_jitless_enabled(v: Option<&str>) -> bool {
    !v.map(str::trim)
        .is_some_and(|v| v == "0" || v.eq_ignore_ascii_case("false") || v.eq_ignore_ascii_case("off") || v.eq_ignore_ascii_case("no"))
}

fn should_apply_v8_jitless_with(configured: bool, env_val: Option<&str>) -> bool {
    if let Some(raw) = env_val {
        let t = raw.trim();
        if !t.is_empty() {
            return v8_jitless_enabled(Some(t));
        }
    }
    configured
}

/// Call a guest `void f(const char*, size_t)` (Win64 ABI).
unsafe fn call_guest_ptr_len(f: usize, p: usize, len: usize) {
    #[cfg(target_arch = "x86_64")]
    {
        let f: unsafe extern "win64" fn(usize, usize) = std::mem::transmute(f);
        f(p, len)
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        x86_runtime::exe::call_va8(f as u64, p as u64, len as u64, 0, 0, 0, 0, 0, 0);
    }
}

unsafe fn call_dll_entry(f: usize, hinst: usize, reason: u32, reserved: usize) -> i32 {
    #[cfg(target_arch = "x86_64")]
    {
        let f: unsafe extern "win64" fn(usize, u32, usize) -> i32 = std::mem::transmute(f);
        f(hinst, reason, reserved)
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        x86_runtime::exe::call_va8(f as u64, hinst as u64, reason as u64, reserved as u64, 0, 0, 0, 0, 0) as i32
    }
}

/// Reserve image memory, preferring `pref`. Returns `None` if the image
/// cannot be relocated and `pref` is unavailable.
unsafe fn map_image_memory(pref: usize, size: usize, relocatable: bool) -> Option<usize> {
    let rw = libc::PROT_READ | libc::PROT_WRITE;
    let flags = libc::MAP_PRIVATE | libc::MAP_ANON;
    let p = libc::mmap(pref as *mut libc::c_void, size, rw, flags, -1, 0);
    if p != libc::MAP_FAILED && p as usize == pref {
        return Some(pref);
    }
    if p != libc::MAP_FAILED {
        libc::munmap(p, size);
    }
    if !relocatable {
        log::error!("image wants fixed base 0x{pref:x} which is unavailable");
        return None;
    }
    // Prefer a deterministic slot in the low iOS/macOS-safe 5..6 GiB window
    // (`0x1_5000_0000..0x1_7F00_0000`, safely above main Mach-O ASLR and below
    // dyld shared cache at `0x1_8000_0000`) so offline `--emit-static-o` builds
    // and iOS device/simulator launches land at the exact same base address even
    // without `extended-virtual-addressing`.
    let mut hint = 0x1_5000_0000usize;
    let step = (size + 0x0010_0000 - 1) & !(0x0010_0000 - 1);
    while hint + size <= 0x1_7F00_0000 {
        let p = libc::mmap(hint as *mut libc::c_void, size, rw, flags, -1, 0);
        if p != libc::MAP_FAILED {
            if p as usize == hint {
                return Some(hint);
            }
            libc::munmap(p, size);
        }
        hint += step.max(0x0010_0000);
    }
    // Fallback: let the kernel pick any free range.
    let p = libc::mmap(std::ptr::null_mut(), size, rw, flags, -1, 0);
    (p != libc::MAP_FAILED).then_some(p as usize)
}

// ---------------------------------------------------------------------------
// LoaderOps
// ---------------------------------------------------------------------------

impl w::LoaderOps for Loader {
    fn load_library(&self, name: &str, flags: u32) -> Result<usize, u32> {
        self.load_library_with_search_path(name, flags, None)
    }

    fn load_library_with_search_path(
        &self,
        name: &str,
        flags: u32,
        search_path: Option<&str>,
    ) -> Result<usize, u32> {
        use w::kernel32::module::*;

        validate_load_library_flags(name, flags)?;
        let extra_search_dirs = search_path
            .map(parse_search_path_dirs)
            .unwrap_or_default();
        let opts = LoadOptions {
            flags,
            extra_search_dirs,
            dll_load_dir: None,
            static_import: false,
            prewarm: false,
        };

        if (flags & DATAFILE_LOAD_FLAGS_MASK) != 0 {
            return match self.load_datafile(name, &opts) {
                Ok(h) => Ok(h),
                Err(e) => {
                    let code = load_error_to_win32(&e);
                    log::warn!("LoadLibraryEx({name:?}, datafile 0x{flags:x}) failed (err={code}): {e:#}");
                    Err(code)
                }
            };
        }

        let _g = self.lock.lock();
        let mark = self.pending_mark();
        match self.load_with_opts(name, &opts) {
            Ok(m) => {
                if (flags & DONT_RESOLVE_DLL_REFERENCES) == 0 && !self.run_init_since(mark, false) {
                    return Err(w::types::err::ERROR_DLL_INIT_FAILED);
                }
                log::info!("LoadLibrary({name:?}, 0x{flags:x}) -> {} 0x{:x}", m.name, m.base);
                Ok(m.base)
            }
            Err(e) => {
                let code = load_error_to_win32(&e);
                log::warn!("LoadLibrary({name:?}, 0x{flags:x}) failed (err={code}): {e:#}");
                Err(code)
            }
        }
    }

    fn load_verified_library(
        &self,
        name: &str,
        file: &std::fs::File,
        bytes: Vec<u8>,
    ) -> Result<usize, u32> {
        let _g = self.lock.lock();
        let (host, host_canon, win_path, identity) =
            Self::resolve_verified_host_path(name, file)?;
        if bytes.len() > u32::MAX as usize
            || !Pe::parse(&bytes).is_ok_and(|pe| pe.headers.is_dll())
        {
            return Err(ERROR_BAD_EXE_FORMAT);
        }
        let norm = pe_image::normalize_dll_name(&win_path);
        if w::is_native_authoritative_dll(&w::canonical_dll(&norm)) {
            log::warn!(
                "LoadVerifiedLibrary({name:?}): {norm} is claimed by native-module binding — refusing guest PE"
            );
            return Err(w::types::err::ERROR_ACCESS_DENIED);
        }
        if let Some(m) = self.find_loaded_by_verified_identity(&host_canon, identity) {
            if !m.initialized.load(Ordering::Acquire)
                || m.dll_digest.as_deref() != Some(w::misc::bcrypt::Digest::Sha256.hash(&bytes).as_slice())
            {
                return Err(ERROR_BAD_EXE_FORMAT);
            }
            m.inc_ref();
            log::info!(
                "LoadVerifiedLibrary({name:?}) -> {} 0x{:x} (existing)",
                m.name,
                m.base
            );
            return Ok(m.base);
        }
        let opts = LoadOptions {
            flags: 0,
            extra_search_dirs: Vec::new(),
            dll_load_dir: None,
            static_import: false,
            prewarm: false,
        };
        let mark = self.pending_mark();
        let mut prefetched = HashMap::new();
        match self.load_pe_from_bytes(
            &host,
            host_canon,
            bytes,
            identity,
            &norm,
            win_path,
            Placement::Preferred(x86_runtime::dll_native::pinned_base(&norm)),
            true,
            &opts,
            &mut prefetched,
            true,
        ) {
            Ok(m) => {
                if !self.run_init_since(mark, false) {
                    return Err(w::types::err::ERROR_DLL_INIT_FAILED);
                }
                log::info!("LoadVerifiedLibrary({name:?}) -> {} 0x{:x}", m.name, m.base);
                Ok(m.base)
            }
            Err(e) => {
                let code = load_error_to_win32(&e);
                log::warn!("LoadVerifiedLibrary({name:?}) failed (err={code}): {e:#}");
                Err(code)
            }
        }
    }

    fn load_host_library(&self, host_path: &std::path::Path) -> Result<usize, u32> {
        let _g = self.lock.lock();
        let canon = std::fs::canonicalize(host_path)
            .map_err(|_| w::types::err::ERROR_MOD_NOT_FOUND)?;
        if let Some(m) = self.find_loaded_by_host_path(&canon) {
            m.inc_ref();
            return Ok(m.base);
        }
        let leaf = canon
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or(w::types::err::ERROR_INVALID_PARAMETER)?;
        let norm = pe_image::normalize_dll_name(leaf);
        let win_path = w::path::to_win(&canon)
            .unwrap_or_else(|| format!("{}\\{leaf}", self.game_win_dir));
        let opts = LoadOptions {
            flags: 0,
            extra_search_dirs: Vec::new(),
            dll_load_dir: canon.parent().map(std::path::Path::to_path_buf),
            static_import: false,
            prewarm: false,
        };
        let mark = self.pending_mark();
        match self.load_pe_with_opts(
            &canon,
            &norm,
            win_path,
            Placement::Preferred(None),
            true,
            &opts,
        ) {
            Ok(m) => {
                if !self.run_init_since(mark, false) {
                    return Err(w::types::err::ERROR_DLL_INIT_FAILED);
                }
                log::info!(
                    "LoadHostLibrary({}) -> {} 0x{:x}",
                    canon.display(),
                    m.name,
                    m.base
                );
                Ok(m.base)
            }
            Err(e) => {
                let code = load_error_to_win32(&e);
                log::warn!("LoadHostLibrary({}) failed (err={code}): {e:#}", canon.display());
                Err(code)
            }
        }
    }

    fn free_library(&self, hmod: usize) -> bool {
        if hmod == 0 {
            w::teb::set_last_error(w::types::err::ERROR_MOD_NOT_FOUND);
            return false;
        }
        if hmod & 3 != 0 {
            let mut dfs = self.datafile_modules.write().unwrap();
            if let Some(pos) = dfs.iter().position(|d| d.handle == hmod) {
                let mut cur = dfs[pos].refs.load(Ordering::Acquire);
                let prev = loop {
                    if cur == 0 {
                        w::teb::set_last_error(w::types::err::ERROR_MOD_NOT_FOUND);
                        return false;
                    }
                    match dfs[pos].refs.compare_exchange_weak(
                        cur,
                        cur - 1,
                        Ordering::AcqRel,
                        Ordering::Acquire,
                    ) {
                        Ok(p) => break p,
                        Err(v) => cur = v,
                    }
                };
                if prev <= 1 {
                    // Retire the handle immediately. Outstanding resource
                    // directory readers keep the mapping alive via Arc.
                    dfs.remove(pos);
                }
                return true;
            }
            w::teb::set_last_error(w::types::err::ERROR_MOD_NOT_FOUND);
            return false;
        }
        let _g = self.lock.lock();
        match self.module_by_base(hmod) {
            Some(m) => {
                // Images are never unmapped (keeps code pointers held elsewhere valid),
                // but refcount transitions are checked so extra `FreeLibrary` calls
                // never underflow `0 -> u32::MAX` and return FALSE as on Windows.
                if m.dec_ref() {
                    true
                } else {
                    w::teb::set_last_error(w::types::err::ERROR_MOD_NOT_FOUND);
                    false
                }
            }
            None => {
                w::teb::set_last_error(w::types::err::ERROR_MOD_NOT_FOUND);
                false
            }
        }
    }

    fn is_module_live(&self, base: usize) -> bool {
        base != 0 && base & 3 == 0
            && self.module_by_base(base).is_some_and(|m| m.refs.load(Ordering::Acquire) != 0)
    }

    fn is_builtin_module(&self, base: usize) -> bool {
        base != 0 && base & 3 == 0 && self.module_by_base(base)
            .is_some_and(|m| m.is_builtin() && m.refs.load(Ordering::Acquire) != 0)
    }

    fn datafile_mapping(&self, handle: usize) -> Option<(usize, usize, Arc<dyn Send + Sync>)> {
        let mappings = self.datafile_modules.read().unwrap();
        let file = mappings.iter().find(|m| m.handle == handle)?;
        Some((file.base, file.size, file.clone()))
    }

    fn module_image_info(&self, base: usize) -> Option<(u32, usize)> {
        let module = self.module_by_base(base)?;
        if module.refs.load(Ordering::Acquire) == 0 {
            return None;
        }
        Some((u32::try_from(module.size).ok()?, module.entry()))
    }

    fn add_ref_module(&self, base: usize, pin: bool) -> bool {
        if base == 0 || base & 3 != 0 {
            return false;
        }
        let Some(module) = self.module_by_base(base) else {
            return false;
        };
        // Freed modules remain mapped for the benefit of cached pointers.
        // Only a real load may revive a zero count. Check and change it in
        // one operation so a concurrent final FreeLibrary cannot race a pin.
        module.refs.fetch_update(Ordering::AcqRel, Ordering::Acquire, |count| {
            match count {
                0 => None,
                PINNED_REF => Some(PINNED_REF),
                _ if pin => Some(PINNED_REF),
                _ if count == PINNED_REF - 1 => None,
                _ => Some(count + 1),
            }
        }).is_ok()
    }

    fn get_module_handle(&self, name: Option<&str>) -> Option<usize> {
        let Some(name) = name else { return self.exe.get().map(|m| m.base) };
        let norm = pe_image::normalize_dll_name(name);
        if self.routing.is_disabled(&norm) {
            return None;
        }
        if let Some(m) = self.find_loaded(&norm) {
            return Some(m.base);
        }
        // ntdll/kernel32/kernelbase are always loaded on Windows.
        if matches!(norm.as_str(), "kernel32.dll" | "kernelbase.dll" | "ntdll.dll") {
            return self.load(&norm, false).ok().map(|m| m.base);
        }
        let routed = self.routing.resolve_target_dll(&norm);
        if self.routing.is_disabled(&routed) {
            return None;
        }
        if let Some(m) = self.find_loaded(&routed) {
            return Some(m.base);
        }
        let canon = w::canonical_dll(&routed);
        if let Some(m) = self.find_loaded(&canon) {
            return Some(m.base);
        }
        None
    }

    fn get_proc_address(&self, hmod: usize, name: ProcName<'_>) -> Option<usize> {
        if hmod & 3 != 0 {
            // Datafile / image-resource handles cannot resolve procedures.
            return None;
        }
        let m = self.module_by_base(hmod)?;
        let a = self.proc_address(&m, name, 0)?;
        if Self::is_code_export(&m, a) {
            Some(self.maybe_trace(&m.name, &name.to_string(), "GetProcAddress", a))
        } else {
            Some(a)
        }
    }

    fn wsa_extension_thunk(&self, ext: w::WsaExtension) -> Option<usize> {
        let page = self.wsa_ext_thunks.get_or_init(|| {
            let entries: Vec<(&'static str, usize)> = w::WsaExtension::ALL
                .iter()
                .map(|&e| (e.symbol_name(), w::misc::ws2_32::wsa_extension_target(e)))
                .collect();
            crate::builtin_image::build_fixed_thunk_page(&entries)
        });
        page.thunks.get(ext as usize).map(|&(va, _)| va)
    }

    fn module_path(&self, hmod: Option<usize>) -> Option<String> {
        match hmod {
            None => self.exe.get().map(|m| m.win_path.clone()),
            Some(h) => self.module_by_base(h).map(|m| m.win_path.clone()),
        }
    }

    fn module_from_address(&self, addr: usize) -> Option<usize> {
        self.module_at(addr).map(|m| m.base)
    }

    fn mapped_image_identity(&self, addr: usize) -> Option<(u64, u64)> {
        if let Some(m) = self.module_at(addr) {
            return m.file_identity;
        }
        self.datafile_modules.read().unwrap().iter()
            .find(|m| addr.wrapping_sub(m.base) < m.size)
            .and_then(|m| m.image_identity)
    }

    fn is_guest_pe_code(&self, addr: usize) -> bool {
        let Some(m) = self.module_at(addr) else {
            return false;
        };
        match &m.kind {
            Kind::Pe { exec_ranges, .. } => {
                let Some(rva) = addr.checked_sub(m.base) else {
                    return false;
                };
                let Ok(rva32) = u32::try_from(rva) else {
                    return false;
                };
                exec_ranges.iter().any(|&(s, e)| rva32 >= s && rva32 < e)
            }
            Kind::Builtin { .. } => false,
        }
    }

    fn loaded_modules(&self) -> Vec<(usize, u32, String)> {
        self.modules()
            .into_iter()
            .map(|m| (m.base, m.size as u32, m.win_path.clone()))
            .collect()
    }

    fn loaded_module_entries(&self) -> Vec<(usize, usize, u16)> {
        // Copy out the list before invoking guest enumeration callbacks.
        // The loader retains the mappings after the last reference drops.
        self.modules().into_iter().filter_map(|module| {
            let refs = module.refs.load(Ordering::Acquire);
            let entry = module.ldr.load(Ordering::Acquire);
            if refs == 0 || entry == 0 {
                return None;
            }
            Some((module.base, entry, refs.min(u16::MAX as u32) as u16))
        }).collect()
    }

    fn thread_attach(&self, t: *mut u8, is_initial: bool) {
        let mods = self.tls_modules.read().unwrap().clone();
        unsafe {
            let arr = libc::calloc(TLS_ARRAY_CAP, 8) as *mut *mut u8;
            teb::set_tls_pointer(t, arr);
            for m in &mods {
                self.tls_add_block(t, m);
            }
        }
        if is_initial {
            return;
        }
        let _g = self.lock.lock();
        for m in self.modules() {
            if m.is_builtin() || !m.initialized.load(Ordering::Acquire) {
                continue;
            }
            // TLS callbacks always execute on thread attach even when
            // `DisableThreadLibraryCalls` disabled `DllMain` notifications.
            m.call_tls_callbacks(DLL_THREAD_ATTACH);
            if m.is_dll() && m.thread_calls.load(Ordering::Relaxed) && m.entry() != 0 {
                unsafe { call_dll_entry(m.entry(), m.base, DLL_THREAD_ATTACH, 0) };
            }
        }
    }

    fn guest_process_detach(&self) -> bool {
        // Wine 12.0-rc2 dlls/ntdll/loader.c process_detach consumes the
        // initialization list backwards, rechecking after every callback.
        // Take each entry before dispatch, so recursive loader activity
        // never runs under the list mutex or observes a second detach.
        let _g = self.lock.lock();
        loop {
            let next = self.detach_order.lock().unwrap().pop();
            let Some(module) = next else { break };
            if module.is_builtin() || !module.initialized.swap(false, Ordering::AcqRel) {
                continue;
            }
            if module.is_dll() && module.entry() != 0 {
                unsafe { call_dll_entry(module.entry(), module.base, DLL_PROCESS_DETACH, 1) };
            }
            module.call_tls_callbacks(DLL_PROCESS_DETACH);
            if module.refs.load(Ordering::Acquire) != 0 {
                module.notify(false);
            }
        }
        true
    }

    fn thread_detach(&self, t: *mut u8) {
        {
            let _g = self.lock.lock();
            for m in self.modules().iter().rev() {
                if m.is_builtin() || !m.initialized.load(Ordering::Acquire) {
                    continue;
                }
                if m.is_dll() && m.thread_calls.load(Ordering::Relaxed) && m.entry() != 0 {
                    unsafe { call_dll_entry(m.entry(), m.base, DLL_THREAD_DETACH, 0) };
                }
                m.call_tls_callbacks(DLL_THREAD_DETACH);
            }
        }
        unsafe {
            let arr = teb::field::<usize>(t, teb::off::TLS_POINTER) as *mut *mut u8;
            if !arr.is_null() {
                for i in 0..TLS_ARRAY_CAP {
                    let p = *arr.add(i);
                    if !p.is_null() {
                        libc::free(p as *mut libc::c_void);
                    }
                }
                libc::free(arr as *mut libc::c_void);
                teb::set_tls_pointer(t, std::ptr::null_mut());
            }
        }
    }

    fn lookup_function_entry(&self, pc: u64) -> Option<(u64, *const RuntimeFunction)> {
        let m = self.module_at(pc as usize)?;
        let Kind::Pe { pdata, .. } = &m.kind else { return None };
        let rva = (pc as usize - m.base) as u32;
        let f = pe_image::find_runtime_function(pdata, rva)?;
        Some((m.base as u64, f as *const RuntimeFunction))
    }

    fn disable_thread_library_calls(&self, hmod: usize) -> bool {
        if hmod == 0 || (hmod & 3) != 0 {
            w::teb::set_last_error(w::types::err::ERROR_MOD_NOT_FOUND);
            return false;
        }
        match self.module_by_base(hmod) {
            Some(m) => {
                // Windows `LdrDisableThreadCalloutsForDll` fails for DLLs with static TLS.
                if m.has_static_tls() {
                    w::teb::set_last_error(w::types::err::ERROR_MOD_NOT_FOUND);
                    return false;
                }
                m.thread_calls.store(false, Ordering::Relaxed);
                let entry = m.ldr.load(Ordering::Acquire) as *mut teb::LdrEntry;
                if !entry.is_null() {
                    const LDR_NO_DLL_CALLS: u32 = 0x0004_0000;
                    // ldr_add_module allocates a naturally aligned entry whose
                    // storage survives unlink. Preserve all other loader flags.
                    unsafe {
                        AtomicU32::from_ptr(&raw mut (*entry).flags)
                            .fetch_or(LDR_NO_DLL_CALLS, Ordering::Relaxed);
                    }
                }
                true
            }
            None => {
                w::teb::set_last_error(w::types::err::ERROR_MOD_NOT_FOUND);
                false
            }
        }
    }

    fn symbolize(&self, addr: usize) -> String {
        self.symbolize_addr(addr)
    }

    fn wait_symbols(&self) {
        crate::symbols::wait();
    }

    fn disassemble(&self, addr: u64, bytes: &[u8], max: usize) -> Vec<String> {
        use iced_x86::{Decoder, DecoderOptions, Formatter, Instruction, IntelFormatter};
        let mut dec = Decoder::with_ip(64, bytes, addr, DecoderOptions::NONE);
        let mut fmt = IntelFormatter::new();
        let mut ins = Instruction::default();
        let mut out = Vec::new();
        while dec.can_decode() && out.len() < max {
            dec.decode_out(&mut ins);
            let off = (ins.ip() - addr) as usize;
            let raw: String = bytes[off..off + ins.len()].iter().map(|b| format!("{b:02x}")).collect();
            let mut text = String::new();
            fmt.format(&ins, &mut text);
            if ins.is_invalid() {
                text = "(bad)".into();
            }
            out.push(format!("{:x}: {raw:<24} {text}", ins.ip()));
            if ins.is_invalid() {
                break;
            }
        }
        out
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    /// `PORT_V8_JITLESS` / `AW2_V8_JITLESS` overrides manifest/plugin `v8_jitless` defaults.
    #[test]
    fn v8_jitless_knob() {
        for on in [None, Some(""), Some("1"), Some("true"), Some("ON"), Some(" yes "), Some("2")] {
            assert!(v8_jitless_enabled(on), "{on:?}");
        }
        for off in ["0", "false", "OFF", " no "] {
            assert!(!v8_jitless_enabled(Some(off)), "{off:?}");
        }
        assert!(should_apply_v8_jitless_with(true, None));
        assert!(should_apply_v8_jitless_with(true, Some("")));
        assert!(!should_apply_v8_jitless_with(true, Some("0")));
        assert!(!should_apply_v8_jitless_with(true, Some("false")));
        assert!(!should_apply_v8_jitless_with(false, None));
        assert!(should_apply_v8_jitless_with(false, Some("1")));
        assert!(should_apply_v8_jitless_with(false, Some("true")));
    }

    /// `DllRoutingTable` policies (`Builtin`, `Guest`, `GuestOnly`, `Disabled`, `Alias`, and
    /// legacy `-foo.dll` / `!foo.dll` / `0` specs) drive `Loader::classify` accurately.
    #[test]
    fn dll_routing_table_classification() {
        let dir = std::env::temp_dir().join(format!("port-loader-route-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // Create dummy PE files on disk for game-dir presence tests.
        for fname in ["bink2w64.dll", "nrd.dll", "strict_present.dll", "disabled_present.dll"] {
            std::fs::write(dir.join(fname), b"MZ").unwrap();
        }
        std::fs::create_dir_all(dir.join("D3D12")).unwrap();
        std::fs::write(dir.join("D3D12").join("D3D12Core.dll"), b"MZ").unwrap();

        // 1. Default routing + legacy env overrides (`-foo.dll`, `!foo.dll`, `0`).
        let default_tbl = port_manifest::DllRoutingTable::new();
        assert!(default_tbl.is_builtin_override("d3d12.dll"));
        assert!(default_tbl.is_builtin_override("d3d12core.dll"));
        assert!(default_tbl.is_builtin_override("bink2w64.dll"));
        assert!(default_tbl.is_builtin_override("mediadecoders.windowsdesktop.dll"));
        assert!(default_tbl.is_builtin_override("sl.interposer.dll"));
        assert!(default_tbl.is_builtin_override("nri.dll"));
        assert!(default_tbl.is_builtin_override("nvcloth_x64.dll"));
        assert!(!default_tbl.is_builtin_override("nrd.dll"));

        assert!(!port_manifest::DllRoutingTable::from_legacy_override_spec(Some("-bink2w64.dll"))
            .is_builtin_override("bink2w64.dll"));
        assert!(!port_manifest::DllRoutingTable::from_legacy_override_spec(Some(
            "!mediadecoders.windowsdesktop.dll"
        ))
        .is_builtin_override("mediadecoders.windowsdesktop.dll"));
        assert!(!port_manifest::DllRoutingTable::from_legacy_override_spec(Some("-sl.interposer.dll"))
            .is_builtin_override("sl.interposer.dll"));
        assert!(!port_manifest::DllRoutingTable::from_legacy_override_spec(Some("0"))
            .is_builtin_override("sl.interposer.dll"));

        // 2. Full manifest routing matrix via Loader::classify().
        let manifest = port_manifest::GameManifest::parse(
            r#"
[dlls]
"disabled_present.dll" = "disabled"
"strict_missing.dll" = "guest-only"
"strict_present.dll" = "guest-only"
"custom_video.dll" = "builtin:bink2w64.dll"
"alias_bink.dll" = "alias:bink2w64.dll"
"alias_disabled.dll" = "alias:disabled_present.dll"
"cycle_a.dll" = "alias:cycle_b.dll"
"cycle_b.dll" = "alias:cycle_a.dll"
"#,
        );
        let routing = manifest.routing_table(&[], None);
        let l = Loader::new_instance(dir.clone(), "C:\\Game".into(), false, routing, false);

        // Builtin override beats game-dir PE (including Agility SDK `D3D12\D3D12Core.dll`).
        assert_eq!(l.classify("bink2w64.dll"), Some(Source::Builtin("bink2w64.dll".into())));
        assert_eq!(l.classify("D3D12Core.dll"), Some(Source::Builtin("d3d12core.dll".into())));
        assert_eq!(
            l.classify("D3D12\\D3D12Core.dll"),
            Some(Source::Builtin("d3d12core.dll".into()))
        );
        assert_eq!(
            l.classify("ext-ms-win-wer-reporting-l1-1-0.dll"),
            Some(Source::Builtin("wer.dll".into()))
        );
        assert_eq!(
            l.classify("ext-ms-win-dxcore-l1-1-0.dll"),
            Some(Source::Builtin("dxcore.dll".into()))
        );
        assert_eq!(
            l.classify("ext-ms-win-ntuser-uicontext-ext-l1-1-0.dll"),
            Some(Source::Builtin("win32u.dll".into()))
        );
        // Explicit Builtin { provider } redirects to provider builtin.
        assert_eq!(l.classify("custom_video.dll"), Some(Source::Builtin("bink2w64.dll".into())));
        // Guest prefers game-dir PE when present, falls back to builtin when absent.
        assert_eq!(l.classify("nrd.dll"), Some(Source::GameDir(dir.join("nrd.dll"))));
        assert_eq!(l.classify("kernel32.dll"), Some(Source::Builtin("kernel32.dll".into())));
        // GuestOnly uses game-dir PE when present, NEVER falls back to builtin even if builtin exists.
        assert_eq!(
            l.classify("strict_present.dll"),
            Some(Source::GameDir(dir.join("strict_present.dll")))
        );
        assert_eq!(l.classify("strict_missing.dll"), None);
        // Verify GuestOnly suppresses builtin fallback for a known builtin DLL too.
        let strict_k32 = port_manifest::GameManifest::parse("[dlls]\n\"kernel32.dll\" = \"guest-only\"\n");
        let l_strict = Loader::new_instance(
            dir.clone(),
            "C:\\Game".into(),
            false,
            strict_k32.routing_table(&[], None),
            false,
        );
        assert_eq!(l_strict.classify("kernel32.dll"), None);
        // Disabled refuses to load even when PE exists in game dir.
        assert_eq!(l.classify("disabled_present.dll"), None);
        // Alias resolves target routing and terminates cycles cleanly.
        assert_eq!(l.classify("alias_bink.dll"), Some(Source::Builtin("bink2w64.dll".into())));
        assert_eq!(l.classify("alias_disabled.dll"), None);
        assert_eq!(l.classify("cycle_a.dll"), None);
        // Verify LoaderOps::get_module_handle respects alias, builtin provider, and disabled routes.
        {
            use win32_rt::LoaderOps as _;
            let bink = l.load("bink2w64.dll", false).expect("load bink2w64 builtin");
            assert_eq!(l.get_module_handle(Some("alias_bink.dll")), Some(bink.base));
            assert_eq!(l.get_module_handle(Some("custom_video.dll")), Some(bink.base));
            assert_eq!(l.get_module_handle(Some("disabled_present.dll")), None);
            assert_eq!(l.get_module_handle(Some("alias_disabled.dll")), None);
        }
        // Legacy `-bink2w64.dll` env override flips bink2w64.dll back to game-dir PE.
        let l_neg = Loader::new_instance(
            dir.clone(),
            "C:\\Game".into(),
            false,
            manifest.routing_table(&[], Some("-bink2w64.dll")),
            false,
        );
        assert_eq!(l_neg.classify("bink2w64.dll"), Some(Source::GameDir(dir.join("bink2w64.dll"))));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(all(target_vendor = "apple", target_arch = "aarch64"))]
    #[test]
    fn unrepresentable_builtin_is_never_published() {
        static INVALID: w::BuiltinDll = w::BuiltinDll {
            name: "invalid-data.dll",
            exports: &[w::Export { name: "Invalid", ptr: w::Ptr(std::ptr::null()) }],
            ordinals: &[(42, "Invalid")],
        };
        let loader = Loader::new_instance(
            std::env::temp_dir(), "C:\\Game".into(), false, port_manifest::DllRoutingTable::new(), false,
        );
        let error = loader.add_builtin(INVALID.name, Some(&INVALID), false)
            .err().expect("a null data target cannot be expressed as an unsigned RVA");
        assert_eq!(load_error_to_win32(&error), w::types::err::ERROR_INVALID_ADDRESS);
        assert!(loader.find_loaded(INVALID.name).is_none());
        assert!(loader.modules.read().unwrap().is_empty());
        let oom = anyhow::Error::from(std::io::Error::from_raw_os_error(libc::ENOMEM))
            .context(BuiltinPlacementError(INVALID.name.to_owned()));
        assert_eq!(load_error_to_win32(&oom), w::types::err::ERROR_NOT_ENOUGH_MEMORY);
        assert_eq!(load_error_to_win32(&anyhow!("missing")), w::types::err::ERROR_MOD_NOT_FOUND);
    }

    /// Every builtin export reachable through the synthesized export
    /// directory resolves to exactly what GetProcAddress returns (by name and
    /// by declared ordinal), so code walking the EAT itself (Streamline, NRI)
    /// sees the same functions as the import resolver.
    #[test]
    fn builtin_eat_matches_get_proc_address() {
        use w::LoaderOps;

        let dir = std::env::temp_dir().join(format!("aw2-eat-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let l = init(dir.clone(), "C:\\Game".into(), false);
        let mut checked = 0usize;
        for d in w::builtin_dlls() {
            let m = l.load(d.name, true).unwrap();
            assert!(matches!(m.kind, Kind::Builtin { .. }), "{} not builtin", d.name);
            assert!(l.is_builtin_module(m.base));
            assert_eq!(l.mapped_image_identity(m.base), None);
            assert!(!l.is_builtin_module(m.base | 1));
            let img = unsafe { std::slice::from_raw_parts(m.base as *const u8, m.size) };
            let pe = Pe::parse(img).unwrap_or_else(|e| panic!("{}: {e}", d.name));
            let ex = pe.exports().unwrap_or_else(|e| panic!("{}: {e}", d.name));
            assert_eq!(ex.dll_name, m.name);
            for e in d.image_exports() {
                if d.is_ordinal_only(e.name) {
                    assert!(ex.by_name(e.name).is_none());
                    assert!(l.proc_address(&m, ProcName::Name(e.name), 0).is_none());
                    continue;
                }
                let gpa = l.proc_address(&m, ProcName::Name(e.name), 0).unwrap();
                let original = e.ptr.0 as usize;
                let is_data = !crate::builtin_image::is_host_code(original);
                if is_data {
                    assert_eq!(gpa, original, "{}!{} lost its provider address", d.name, e.name);
                    assert!(!m.contains(gpa), "{}!{} unexpectedly inside image", d.name, e.name);
                }
                match ex.by_name(e.name) {
                    Some(x) => {
                        let ExportTarget::Rva(r) = x.target else { panic!("{}!{} forwarder", d.name, e.name) };
                        assert_eq!(m.base + r as usize, gpa, "{}!{}", d.name, e.name);
                        checked += 1;
                    }
                    None => assert!(
                        !cfg!(all(target_vendor = "apple", target_arch = "aarch64")) && is_data,
                        "{}!{} missing from the EAT", d.name, e.name
                    ),
                }
            }
            for &(o, n) in d.ordinals {
                let gpa = l.proc_address(&m, ProcName::Ordinal(o), 0).unwrap();
                if !d.is_ordinal_only(n) {
                    assert_eq!(gpa, l.proc_address(&m, ProcName::Name(n), 0).unwrap(), "{}!#{o}", d.name);
                }
                if let Some(x) = ex.by_ordinal(o as u32) {
                    if d.is_ordinal_only(n) {
                        assert!(x.name.is_none(), "{}!#{o} acquired a name", d.name);
                    }
                    let ExportTarget::Rva(r) = x.target else { panic!() };
                    assert_eq!(m.base + r as usize, gpa, "{}!#{o}", d.name);
                } else {
                    // The legacy x86-64 host executes its thunks directly and
                    // cannot put them in the non-executable ARM64 reservation.
                    let target = w::lookup_ordinal(d.name, o).unwrap() as usize;
                    assert!(!cfg!(all(target_vendor = "apple", target_arch = "aarch64"))
                            && !crate::builtin_image::is_host_code(target) && ex.by_name(n).is_none(),
                            "{}!#{o} missing for {n}", d.name);
                }
            }
        }
        assert!(checked > 1000, "only {checked} exports checked");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Pure-Rust builder for a minimal valid relocated-ready x86-64 PE32+ DLL/plugin fixture.
    ///
    /// Layout (FileAlignment = 0x200, SectionAlignment = 0x1000, SizeOfImage = 0x4000):
    /// - `.text`  @ RVA 0x1000 (raw 0x200, size 0x200):
    ///   - 0x1000: `DllMain` -> writes 1 to `[.data+0x00]` (`dllmain_ran`), returns `TRUE (1)`
    ///   - 0x1020: TLS callback -> writes 1 to `[.data+0x04]` (`tls_ran`), returns
    ///   - 0x1040: exported `compute_fn` (ordinal 10): `lea rax, [rcx + rdx + 42]; ret`
    ///   - 0x1060: ordinal-only export `#11`: `mov eax, 0xCAFE; ret`
    /// - `.rdata` @ RVA 0x2000 (raw 0x400, size 0x600):
    ///   - 0x2000: `IMAGE_EXPORT_DIRECTORY` (`compute_fn`=#10, ordinal-only `#11`, `g_magic_data`=#12 -> RVA 0x3008)
    ///   - 0x2180: optional static `IMAGE_IMPORT_DESCRIPTOR` (when `static_import_dll` is `Some`)
    ///   - 0x2280: optional `ImgDelayDescr` (when `delay_import_dll` is `Some`, lazy & non-fatal)
    ///   - 0x2380: optional `IMAGE_TLS_DIRECTORY64` + callback array (when `with_tls` is true)
    ///   - 0x2480: `.pdata` `RUNTIME_FUNCTION` entries for `0x1000`, `0x1020`, `0x1040`, `0x1060`
    /// - `.data`  @ RVA 0x3000 (raw 0xA00, size 0x200):
    ///   - 0x3000: `dllmain_ran: u32` (0 initially)
    ///   - 0x3004: `tls_ran: u32` (0 initially)
    ///   - 0x3008: `g_magic_data: u32` (`0x1234_5678`)
    ///   - 0x3010: TLS index slot (`u32`)
    ///   - 0x3020: static IAT slot (`u64`)
    ///   - 0x3040: delay-load module handle + delay IAT slot
    fn build_synthetic_plugin_pe(
        dll_name: &str,
        image_base: u64,
        is_dll: bool,
        static_import_dll: Option<(&str, &str)>,
        delay_import_dll: Option<(&str, &str)>,
        with_tls: bool,
    ) -> Vec<u8> {
        let mut img = vec![0u8; 0xC00];
        let w16 = |b: &mut [u8], o: usize, v: u16| b[o..o + 2].copy_from_slice(&v.to_le_bytes());
        let w32 = |b: &mut [u8], o: usize, v: u32| b[o..o + 4].copy_from_slice(&v.to_le_bytes());
        let w64 = |b: &mut [u8], o: usize, v: u64| b[o..o + 8].copy_from_slice(&v.to_le_bytes());
        let wstr = |b: &mut [u8], o: usize, s: &str| {
            b[o..o + s.len()].copy_from_slice(s.as_bytes());
            b[o + s.len()] = 0;
        };

        img[0..2].copy_from_slice(b"MZ");
        let pe = 0x80usize;
        w32(&mut img, 0x3C, pe as u32);
        w32(&mut img, pe, 0x0000_4550);
        w16(&mut img, pe + 4, IMAGE_FILE_MACHINE_AMD64);
        w16(&mut img, pe + 6, 3); // .text, .rdata, .data
        w16(&mut img, pe + 20, 240);
        w16(&mut img, pe + 22, if is_dll { 0x2022 } else { 0x0022 });

        let opt = pe + 24;
        w16(&mut img, opt, 0x20B);
        w32(&mut img, opt + 16, 0x1000); // AddressOfEntryPoint
        w64(&mut img, opt + 24, image_base);
        w32(&mut img, opt + 32, 0x1000);
        w32(&mut img, opt + 36, 0x200);
        w16(&mut img, opt + 40, 6);
        w16(&mut img, opt + 48, 6);
        w32(&mut img, opt + 56, 0x4000); // SizeOfImage
        w32(&mut img, opt + 60, 0x200); // SizeOfHeaders
        w16(&mut img, opt + 68, 3);
        w16(&mut img, opt + 70, 0x0040); // DYNAMIC_BASE
        w64(&mut img, opt + 72, 0x0010_0000);
        w64(&mut img, opt + 80, 0x0001_0000);
        w64(&mut img, opt + 88, 0x0010_0000);
        w64(&mut img, opt + 96, 0x0001_0000);
        w32(&mut img, opt + 108, 16);

        // DataDirectory[0]: Export Directory @ RVA 0x2000 (size 0x160)
        w32(&mut img, opt + 112, 0x2000);
        w32(&mut img, opt + 112 + 4, 0x160);
        // DataDirectory[1]: Import Directory @ RVA 0x2180 (if present)
        if static_import_dll.is_some() {
            w32(&mut img, opt + 112 + 8, 0x2180);
            w32(&mut img, opt + 112 + 12, 40);
        }
        // DataDirectory[3]: Exception (.pdata) @ RVA 0x2480 (4 * 12 = 48 bytes)
        w32(&mut img, opt + 112 + 3 * 8, 0x2480);
        w32(&mut img, opt + 112 + 3 * 8 + 4, 48);
        // DataDirectory[9]: TLS Directory @ RVA 0x2380 (40 bytes)
        if with_tls {
            w32(&mut img, opt + 112 + 9 * 8, 0x2380);
            w32(&mut img, opt + 112 + 9 * 8 + 4, 40);
        }
        // DataDirectory[13]: Delay Import Directory @ RVA 0x2280 (64 bytes)
        if delay_import_dll.is_some() {
            w32(&mut img, opt + 112 + 13 * 8, 0x2280);
            w32(&mut img, opt + 112 + 13 * 8 + 4, 64);
        }

        // Section headers
        let sh = opt + 240;
        let write_sec = |b: &mut [u8], idx: usize, name: &[u8], rva: u32, raw_off: u32, raw_sz: u32, ch: u32| {
            let s = sh + idx * 40;
            b[s..s + name.len()].copy_from_slice(name);
            w32(b, s + 8, raw_sz);
            w32(b, s + 12, rva);
            w32(b, s + 16, raw_sz);
            w32(b, s + 20, raw_off);
            w32(b, s + 36, ch);
        };
        write_sec(&mut img, 0, b".text", 0x1000, 0x200, 0x200, 0x6000_0020);
        write_sec(&mut img, 1, b".rdata", 0x2000, 0x400, 0x600, 0x4000_0040);
        write_sec(&mut img, 2, b".data", 0x3000, 0xA00, 0x200, 0xC000_0040);

        // `.text` @ file 0x200 (RVA 0x1000)
        // 0x1000: DllMain -> mov dword ptr [rip + 0x1FF6], 1; mov eax, 1; ret
        let dllmain: &[u8] = &[
            0xC7, 0x05, 0xF6, 0x1F, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00,
            0xB8, 0x01, 0x00, 0x00, 0x00,
            0xC3,
        ];
        img[0x200..0x200 + dllmain.len()].copy_from_slice(dllmain);
        // 0x1020: TLS callback -> mov dword ptr [rip + 0x1FDA], 1; ret
        let tls_cb: &[u8] = &[
            0xC7, 0x05, 0xDA, 0x1F, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00,
            0xC3,
        ];
        img[0x220..0x220 + tls_cb.len()].copy_from_slice(tls_cb);
        // 0x1040: compute_fn -> lea rax, [rcx + rdx + 42]; ret
        let compute_fn: &[u8] = &[0x48, 0x8D, 0x44, 0x11, 0x2A, 0xC3];
        img[0x240..0x240 + compute_fn.len()].copy_from_slice(compute_fn);
        // 0x1060: ordinal-only #11 -> mov eax, 0xCAFE; ret
        let ord_fn: &[u8] = &[0xB8, 0xFE, 0xCA, 0x00, 0x00, 0xC3];
        img[0x260..0x260 + ord_fn.len()].copy_from_slice(ord_fn);

        // `.rdata` @ file 0x400 (RVA 0x2000)
        // Export Directory @ 0x2000 (file 0x400): Base=10, 3 funcs (#10 compute_fn, #11 ordinal-only, #12 g_magic_data)
        let exp = 0x400usize;
        w32(&mut img, exp + 12, 0x2080); // Name RVA
        w32(&mut img, exp + 16, 10); // Base ordinal
        w32(&mut img, exp + 20, 3); // NumberOfFunctions
        w32(&mut img, exp + 24, 2); // NumberOfNames (sorted: "compute_fn", "g_magic_data")
        w32(&mut img, exp + 28, 0x2040); // AddressOfFunctions
        w32(&mut img, exp + 32, 0x2050); // AddressOfNames
        w32(&mut img, exp + 36, 0x2060); // AddressOfNameOrdinals

        w32(&mut img, exp + 0x40, 0x1040); // index 0 (#10) -> compute_fn (code)
        w32(&mut img, exp + 0x44, 0x1060); // index 1 (#11) -> ordinal-only (code)
        w32(&mut img, exp + 0x48, 0x3008); // index 2 (#12) -> g_magic_data (data in .data)

        w32(&mut img, exp + 0x50, 0x20B0); // "compute_fn"
        w32(&mut img, exp + 0x54, 0x20C0); // "g_magic_data"
        w16(&mut img, exp + 0x60, 0); // compute_fn -> index 0 (#10)
        w16(&mut img, exp + 0x62, 2); // g_magic_data -> index 2 (#12)
        wstr(&mut img, exp + 0x80, dll_name);
        wstr(&mut img, exp + 0xB0, "compute_fn");
        wstr(&mut img, exp + 0xC0, "g_magic_data");

        // Optional static import directory @ RVA 0x2180 (file 0x580)
        if let Some((imp_dll, imp_sym)) = static_import_dll {
            let imp = 0x580usize;
            w32(&mut img, imp, 0x21B0); // OriginalFirstThunk (INT)
            w32(&mut img, imp + 12, 0x21D0); // Name RVA
            w32(&mut img, imp + 16, 0x3020); // FirstThunk (IAT in .data)
            w64(&mut img, imp + 0x30, 0x2200); // INT[0] -> IMAGE_IMPORT_BY_NAME @ 0x2200
            wstr(&mut img, imp + 0x50, imp_dll);
            w16(&mut img, imp + 0x80, 0); // hint
            wstr(&mut img, imp + 0x82, imp_sym);
        }

        // Optional delay-load import directory @ RVA 0x2280 (file 0x680)
        if let Some((dimp_dll, dimp_sym)) = delay_import_dll {
            let dimp = 0x680usize;
            w32(&mut img, dimp, 1); // grAttrs = dlattrRva (1)
            w32(&mut img, dimp + 4, 0x22D0); // szName RVA
            w32(&mut img, dimp + 8, 0x3040); // phmod RVA
            w32(&mut img, dimp + 12, 0x3048); // pIAT RVA
            w32(&mut img, dimp + 16, 0x22C0); // pINT RVA
            w64(&mut img, dimp + 0x40, 0x2300); // delay INT[0] -> IMAGE_IMPORT_BY_NAME @ 0x2300
            wstr(&mut img, dimp + 0x50, dimp_dll);
            w16(&mut img, dimp + 0x80, 0);
            wstr(&mut img, dimp + 0x82, dimp_sym);
        }

        // Optional TLS directory @ RVA 0x2380 (file 0x780)
        if with_tls {
            let tls = 0x780usize;
            w64(&mut img, tls, image_base + 0x3080); // StartAddressOfRawData
            w64(&mut img, tls + 8, image_base + 0x3090); // EndAddressOfRawData
            w64(&mut img, tls + 16, image_base + 0x3010); // AddressOfIndex
            w64(&mut img, tls + 24, image_base + 0x23C0); // AddressOfCallBacks
            // Callback array @ RVA 0x23C0 (file 0x7C0)
            w64(&mut img, tls + 0x40, image_base + 0x1020);
            w64(&mut img, tls + 0x48, 0);
        }

        // `.pdata` @ RVA 0x2480 (file 0x880)
        let pdata = 0x880usize;
        for (i, (b, e)) in [
            (0x1000u32, 0x1010u32),
            (0x1020, 0x102B),
            (0x1040, 0x1046),
            (0x1060, 0x1066),
        ]
        .into_iter()
        .enumerate()
        {
            w32(&mut img, pdata + i * 12, b);
            w32(&mut img, pdata + i * 12 + 4, e);
            w32(&mut img, pdata + i * 12 + 8, 0x2500);
        }
        img[0x900] = 0x01; // UNWIND_INFO v1 @ RVA 0x2500

        // `.data` @ file 0xA00 (RVA 0x3000)
        w32(&mut img, 0xA00, 0); // dllmain_ran = 0
        w32(&mut img, 0xA04, 0); // tls_ran = 0
        w32(&mut img, 0xA08, 0x1234_5678); // g_magic_data

        // Sanity-verify our fixture parses cleanly with pe-image.
        let parsed = Pe::parse(&img).expect("synthetic plugin PE must parse");
        assert!(parsed.exports().unwrap().by_name("compute_fn").is_some());
        if delay_import_dll.is_some() {
            assert_eq!(parsed.delay_imports().unwrap().len(), 1);
        }
        img
    }

    #[test]
    fn dll_search_paths_load_library_ex_and_datafile_modes() {
        use w::kernel32::module::*;
        use w::LoaderOps as _;

        reset_dll_search_state();
        let root = std::env::temp_dir().join(format!("port-loader-search-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let app_dir = root.join("app");
        let user_dir = root.join("user_dirs");
        let legacy_dir = root.join("legacy_dir");
        let cwd_dir = root.join("cwd_dir");
        let nested_dir = app_dir.join("plugins").join("nested");
        let hint_dir = root.join("ldr_hint");
        for d in [&app_dir, &user_dir, &legacy_dir, &cwd_dir, &nested_dir, &hint_dir] {
            std::fs::create_dir_all(d).unwrap();
        }

        w::path::add_mount("T:\\TestPkg", &root);
        w::path::set_cwd("T:\\TestPkg\\cwd_dir");

        // Build distinct synthetic x64 PE32+ plugins.
        std::fs::write(
            app_dir.join("app_only.dll"),
            build_synthetic_plugin_pe("app_only.dll", 0x1_6100_0000, true, None, None, true),
        )
        .unwrap();
        std::fs::write(
            user_dir.join("user_only.dll"),
            build_synthetic_plugin_pe("user_only.dll", 0x1_6200_0000, true, None, None, false),
        )
        .unwrap();
        std::fs::write(
            legacy_dir.join("legacy_only.dll"),
            build_synthetic_plugin_pe("legacy_only.dll", 0x1_6300_0000, true, None, None, false),
        )
        .unwrap();
        std::fs::write(
            cwd_dir.join("cwd_only.dll"),
            build_synthetic_plugin_pe("cwd_only.dll", 0x1_6400_0000, true, None, None, false),
        )
        .unwrap();
        // Nested plugin imports its sibling `nested_dep.dll` (only in `plugins/nested/`)
        // AND delay-imports a nonexistent optional DLL (`optional_missing_delay.dll`).
        std::fs::write(
            nested_dir.join("nested_dep.dll"),
            build_synthetic_plugin_pe("nested_dep.dll", 0x1_6500_0000, true, None, None, false),
        )
        .unwrap();
        std::fs::write(
            nested_dir.join("nested_plugin.pyd"),
            build_synthetic_plugin_pe(
                "nested_plugin.pyd",
                0x1_6600_0000,
                true,
                Some(("nested_dep.dll", "compute_fn")),
                Some(("optional_missing_delay.dll", "MissingOptional")),
                true,
            ),
        )
        .unwrap();
        // Second nested plugin for LOAD_WITH_ALTERED_SEARCH_PATH
        let altered_dir = app_dir.join("plugins").join("altered");
        std::fs::create_dir_all(&altered_dir).unwrap();
        std::fs::write(
            altered_dir.join("alt_dep.dll"),
            build_synthetic_plugin_pe("alt_dep.dll", 0x1_6700_0000, true, None, None, false),
        )
        .unwrap();
        std::fs::write(
            altered_dir.join("alt_plugin.node"),
            build_synthetic_plugin_pe(
                "alt_plugin.node",
                0x1_6800_0000,
                true,
                Some(("alt_dep.dll", "compute_fn")),
                None,
                false,
            ),
        )
        .unwrap();
        // Plugin with an unsatisfied static import (for datafile & DONT_RESOLVE tests)
        std::fs::write(
            app_dir.join("broken_dep.ocx"),
            build_synthetic_plugin_pe(
                "broken_dep.ocx",
                0x1_6900_0000,
                true,
                Some(("definitely_missing_dep.dll", "Nope")),
                None,
                true,
            ),
        )
        .unwrap();
        // Plugin in LdrLoadDll PathToFile hint directory
        std::fs::write(
            hint_dir.join("hint_only.dll"),
            build_synthetic_plugin_pe("hint_only.dll", 0x1_6A00_0000, true, None, None, false),
        )
        .unwrap();

        let l = Loader::new_instance(
            app_dir.clone(),
            "T:\\TestPkg\\app".into(),
            false,
            port_manifest::DllRoutingTable::new(),
            false,
        );

        // 1. Missing DLL returns ERROR_MOD_NOT_FOUND.
        assert_eq!(
            l.load_library("does_not_exist.dll", 0),
            Err(w::types::err::ERROR_MOD_NOT_FOUND)
        );

        // 2. LOAD_LIBRARY_AS_DATAFILE / AS_DATAFILE_EXCLUSIVE / AS_IMAGE_RESOURCE succeed even with
        //    missing static imports, NEVER run TLS/DllMain, return tagged handles, fail GetProcAddress,
        //    do not appear in GetModuleHandle, and FreeLibrary cleanly.
        use std::os::unix::fs::MetadataExt;
        let broken = app_dir.join("broken_dep.ocx");
        let original = std::fs::metadata(&broken).unwrap();
        let identity = (original.dev(), original.ino());
        for (flags, expected_tag) in [
            (LOAD_LIBRARY_AS_DATAFILE, 1usize),
            (LOAD_LIBRARY_AS_DATAFILE_EXCLUSIVE, 1usize),
            (LOAD_LIBRARY_AS_IMAGE_RESOURCE, 2usize),
        ] {
            let h = l
                .load_library("broken_dep.ocx", flags)
                .expect("datafile load must succeed without resolving imports");
            assert_eq!(h & 3, expected_tag);
            let base = h & !3;
            unsafe {
                assert_eq!(std::ptr::read_unaligned((base + 0x3000) as *const u32), 0, "DllMain must not run");
                assert_eq!(std::ptr::read_unaligned((base + 0x3004) as *const u32), 0, "TLS must not run");
                assert_eq!(std::ptr::read_unaligned((base + 0x3008) as *const u32), 0x1234_5678);
            }
            assert!(l.get_module_handle(Some("broken_dep.ocx")).is_none());
            assert!(l.get_proc_address(h, ProcName::Name("compute_fn")).is_none());
            let (start, size, guard) = l.datafile_mapping(h).unwrap();
            assert_eq!(start, base);
            assert!(size >= 0x300c);
            assert!(l.datafile_mapping(base).is_none());
            assert!(!l.is_builtin_module(h));
            assert_eq!(l.mapped_image_identity(start + 0x3008), (expected_tag == 2).then_some(identity));
            assert!(l.free_library(h));
            assert!(l.datafile_mapping(h).is_none());
            assert_eq!(l.mapped_image_identity(start + 0x3008), None);
            assert_eq!(unsafe { std::ptr::read_unaligned((start + 0x3008) as *const u32) }, 0x1234_5678);
            drop(guard);
        }

        // 3. DONT_RESOLVE_DLL_REFERENCES maps image without resolving imports or running TLS/DllMain,
        //    returns page-aligned handle, and DOES allow GetProcAddress (code & data exports).
        let h_nores = l
            .load_library("broken_dep.ocx", DONT_RESOLVE_DLL_REFERENCES)
            .expect("DONT_RESOLVE_DLL_REFERENCES must succeed with missing imports");
        assert_eq!(h_nores & 3, 0);
        // The original mapping remains associated with the first inode
        // even if another file appears at exactly the same host path.
        let moved = app_dir.join("moved.ocx");
        std::fs::rename(&broken, &moved).unwrap();
        std::fs::copy(&moved, &broken).unwrap();
        assert_ne!(std::fs::metadata(&broken).unwrap().ino(), identity.1);
        assert_eq!(l.mapped_image_identity(h_nores + 0x1040), Some(identity));
        std::fs::rename(&moved, &broken).unwrap();
        unsafe {
            assert_eq!(std::ptr::read_unaligned((h_nores + 0x3000) as *const u32), 0);
            assert_eq!(std::ptr::read_unaligned((h_nores + 0x3004) as *const u32), 0);
        }
        assert_eq!(l.get_module_handle(Some("broken_dep.ocx")), Some(h_nores));
        assert_eq!(
            l.get_proc_address(h_nores, ProcName::Name("compute_fn")),
            Some(h_nores + 0x1040)
        );
        assert_eq!(
            l.get_proc_address(h_nores, ProcName::Ordinal(11)),
            Some(h_nores + 0x1060)
        );
        let data_ptr = l
            .get_proc_address(h_nores, ProcName::Name("g_magic_data"))
            .expect("data export must resolve");
        assert_eq!(data_ptr, h_nores + 0x3008);
        assert_eq!(unsafe { std::ptr::read_unaligned(data_ptr as *const u32) }, 0x1234_5678);
        assert!(l.get_proc_address(h_nores, ProcName::Name("no_such_export")).is_none());

        // Use the same real PE export table for a selectively hooked module.
        let module = l.module_by_base(h_nores).unwrap();
        let Kind::Pe { exports, .. } = &module.kind else { unreachable!() };
        let ordinal = exports.by_name("compute_fn").unwrap().ordinal as u16;
        let native = w::lookup("kernel32.dll", "SwitchToThread").unwrap();
        let hooks = [
            w::Export { name: "compute_fn", ptr: w::Ptr(native) },
            w::Export { name: "no_such_export", ptr: w::Ptr(native) },
        ];
        let resolve = |name| l.pe_proc_address(h_nores, exports, &hooks, name, 0);
        assert_eq!(resolve(ProcName::Name("compute_fn")), Some(native as usize));
        assert_eq!(resolve(ProcName::Ordinal(ordinal)), Some(native as usize));
        assert_eq!(resolve(ProcName::Name("g_magic_data")), Some(data_ptr));
        assert_eq!(resolve(ProcName::Name("no_such_export")), None);
        drop(module);
        assert!(l.free_library(h_nores));

        // 4. AddDllDirectory + LOAD_LIBRARY_SEARCH_USER_DIRS / RemoveDllDirectory.
        assert_eq!(
            l.load_library("user_only.dll", 0),
            Err(w::types::err::ERROR_MOD_NOT_FOUND)
        );
        let user_w = w::strings::to_wide_z("T:\\TestPkg\\user_dirs");
        let cookie = unsafe { AddDllDirectory(user_w.as_ptr()) };
        assert!(!cookie.is_null());
        // Still NOT found under legacy flags=0 (AddDllDirectory requires USER_DIRS/DEFAULT_DIRS).
        assert_eq!(
            l.load_library("user_only.dll", 0),
            Err(w::types::err::ERROR_MOD_NOT_FOUND)
        );
        // Found with LOAD_LIBRARY_SEARCH_USER_DIRS!
        let h_user = l
            .load_library("user_only.dll", LOAD_LIBRARY_SEARCH_USER_DIRS)
            .expect("LOAD_LIBRARY_SEARCH_USER_DIRS must find AddDllDirectory entry");
        assert_ne!(h_user, 0);
        assert_eq!(unsafe { RemoveDllDirectory(cookie) }, w::types::TRUE);

        // 5. SetDllDirectoryW("") removes CWD; SetDllDirectoryW(NULL) restores CWD; SetDllDirectoryW(dir) searches dir.
        let empty_w = w::strings::to_wide_z("");
        assert_eq!(unsafe { SetDllDirectoryW(empty_w.as_ptr()) }, w::types::TRUE);
        assert_eq!(
            l.load_library("cwd_only.dll", 0),
            Err(w::types::err::ERROR_MOD_NOT_FOUND)
        );
        let legacy_w = w::strings::to_wide_z("T:\\TestPkg\\legacy_dir");
        assert_eq!(unsafe { SetDllDirectoryW(legacy_w.as_ptr()) }, w::types::TRUE);
        assert!(l.load_library("legacy_only.dll", 0).is_ok());
        assert_eq!(unsafe { SetDllDirectoryW(std::ptr::null()) }, w::types::TRUE);
        assert!(l.load_library("cwd_only.dll", 0).is_ok());

        // 6. SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32) blocks app-dir DLLs,
        //    while LOAD_LIBRARY_SEARCH_APPLICATION_DIR finds app-dir DLLs and executes TLS + DllMain!
        assert_eq!(
            unsafe { SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32) },
            w::types::TRUE
        );
        assert_eq!(
            l.load_library("app_only.dll", 0),
            Err(w::types::err::ERROR_MOD_NOT_FOUND)
        );
        let h_app = l
            .load_library("app_only.dll", LOAD_LIBRARY_SEARCH_APPLICATION_DIR)
            .expect("explicit APPLICATION_DIR must find app_only.dll");
        unsafe {
            assert_eq!(std::ptr::read_unaligned((h_app + 0x3000) as *const u32), 1, "DllMain must run on normal load");
            assert_eq!(std::ptr::read_unaligned((h_app + 0x3004) as *const u32), 1, "TLS callback must run on normal load");
        }
        reset_dll_search_state();

        // 7. Nested plugin loading its sibling dependency:
        //    - Without DLL_LOAD_DIR or ALTERED_SEARCH_PATH -> fails because `nested_dep.dll` is not in app dir.
        assert_eq!(
            l.load_library("T:\\TestPkg\\app\\plugins\\nested\\nested_plugin.pyd", 0),
            Err(w::types::err::ERROR_MOD_NOT_FOUND)
        );
        //    - With LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS -> finds sibling `nested_dep.dll`,
        //      while missing delay-import `optional_missing_delay.dll` remains lazy & non-fatal!
        let h_nested = l
            .load_library(
                "T:\\TestPkg\\app\\plugins\\nested\\nested_plugin.pyd",
                LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS,
            )
            .expect("LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR must resolve sibling dependency");
        assert!(l.get_module_handle(Some("nested_dep.dll")).is_some());
        assert!(l.get_module_handle(Some("optional_missing_delay.dll")).is_none());
        unsafe {
            assert_eq!(std::ptr::read_unaligned((h_nested + 0x3000) as *const u32), 1);
            assert_eq!(std::ptr::read_unaligned((h_nested + 0x3004) as *const u32), 1);
        }

        // 8. Nested plugin loading sibling dependency via LOAD_WITH_ALTERED_SEARCH_PATH.
        let h_alt = l
            .load_library(
                "T:\\TestPkg\\app\\plugins\\altered\\alt_plugin.node",
                LOAD_WITH_ALTERED_SEARCH_PATH,
            )
            .expect("LOAD_WITH_ALTERED_SEARCH_PATH must resolve sibling dependency");
        assert_ne!(h_alt, 0);
        assert!(l.get_module_handle(Some("alt_dep.dll")).is_some());

        // 9. LdrLoadDll PathToFile hint directory resolution.
        assert_eq!(
            l.load_library("hint_only.dll", 0),
            Err(w::types::err::ERROR_MOD_NOT_FOUND)
        );
        let h_hint = l
            .load_library_with_search_path("hint_only.dll", 0, Some("T:\\TestPkg\\ldr_hint"))
            .expect("PathToFile search hint must resolve hint_only.dll");
        assert_ne!(h_hint, 0);

        reset_dll_search_state();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn prewarm_maps_discovered_and_declared_plugins_without_running_tls_or_dllmain() {
        use w::LoaderOps as _;

        let root = std::env::temp_dir().join(format!("port-loader-prewarm-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let sub_py = root.join("plugins/py");
        let sub_node = root.join("addons/node");
        let sub_custom = root.join("declared");
        for d in [&sub_py, &sub_node, &sub_custom] {
            std::fs::create_dir_all(d).unwrap();
        }

        let exe_path = root.join("MainApp.exe");
        std::fs::write(
            &exe_path,
            build_synthetic_plugin_pe("MainApp.exe", 0x1_4000_0000, false, None, None, false),
        )
        .unwrap();
        // Sibling dependency + nested .pyd with TLS + DllMain + missing delay import
        std::fs::write(
            sub_py.join("py_helper.dll"),
            build_synthetic_plugin_pe("py_helper.dll", 0x1_7100_0000, true, None, None, true),
        )
        .unwrap();
        std::fs::write(
            sub_py.join("ext_mod.pyd"),
            build_synthetic_plugin_pe(
                "ext_mod.pyd",
                0x1_7200_0000,
                true,
                Some(("py_helper.dll", "compute_fn")),
                Some(("lazy_absent.dll", "OptionalFunc")),
                true,
            ),
        )
        .unwrap();
        // Nested .node plugin
        std::fs::write(
            sub_node.join("native.node"),
            build_synthetic_plugin_pe("native.node", 0x1_7300_0000, true, None, None, true),
        )
        .unwrap();
        // Declared plugin with custom extension in manifest `bundled_plugins`
        std::fs::write(
            sub_custom.join("custom_mod.ocx"),
            build_synthetic_plugin_pe("custom_mod.ocx", 0x1_7400_0000, true, None, None, true),
        )
        .unwrap();

        let manifest = port_manifest::GameManifest::parse(
            r#"
[runtime]
bundled_plugins = ["declared/custom_mod.ocx"]
plugin_dirs = ["plugins/py"]
"#,
        );
        // Enable `trace = true` to also verify code vs data export identity is preserved under tracing!
        let l = Loader::new_instance(
            root.clone(),
            "C:\\PrewarmApp".into(),
            true,
            manifest.routing_table(&[], None),
            false,
        );
        let _exe = l
            .load_pe(&exe_path, "mainapp.exe", "C:\\PrewarmApp\\MainApp.exe".into(), None)
            .unwrap();

        let mapped_plugins = l.prewarm_map_bundled_plugins(&exe_path, Some(&manifest));
        let names: Vec<String> = mapped_plugins.iter().map(|m| m.name.clone()).collect();
        assert!(names.contains(&"ext_mod.pyd".to_string()), "got {names:?}");
        assert!(names.contains(&"native.node".to_string()), "got {names:?}");
        assert!(names.contains(&"custom_mod.ocx".to_string()), "got {names:?}");
        assert!(l.get_module_handle(Some("py_helper.dll")).is_some());
        // Delay-import DLL must NOT have been eagerly loaded!
        assert!(l.get_module_handle(Some("lazy_absent.dll")).is_none());

        // ZERO TLS callbacks and ZERO DllMain executions during prewarm!
        for m in &mapped_plugins {
            assert!(!m.initialized.load(Ordering::Acquire), "{} must remain uninitialized", m.name);
            unsafe {
                assert_eq!(
                    std::ptr::read_unaligned((m.base + 0x3000) as *const u32),
                    0,
                    "{}: DllMain must NOT run during prewarm",
                    m.name
                );
                assert_eq!(
                    std::ptr::read_unaligned((m.base + 0x3004) as *const u32),
                    0,
                    "{}: TLS callback must NOT run during prewarm",
                    m.name
                );
            }
        }

        // Verify dynamic GetProcAddress by name & ordinal AND code vs data export identity
        // (even with `trace = true`, data export must NEVER be wrapped in a code trace thunk!).
        let ext = mapped_plugins.iter().find(|m| m.name == "ext_mod.pyd").unwrap();
        let code_by_name = l
            .get_proc_address(ext.base, ProcName::Name("compute_fn"))
            .expect("code export by name");
        let code_by_ord = l
            .get_proc_address(ext.base, ProcName::Ordinal(11))
            .expect("ordinal-only code export");
        let data_by_name = l
            .get_proc_address(ext.base, ProcName::Name("g_magic_data"))
            .expect("data export by name");
        assert_ne!(code_by_name, data_by_name);
        assert_ne!(code_by_ord, data_by_name);
        // Data export must point directly to `.data` holding 0x1234_5678 (NOT a trace thunk!).
        assert_eq!(data_by_name, ext.base + 0x3008);
        assert_eq!(
            unsafe { std::ptr::read_unaligned(data_by_name as *const u32) },
            0x1234_5678
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn static_exe_requires_a_complete_relocatable_image_and_exact_mapping() {
        const BASE: u64 = 0x1_4000_0000;
        const OPT: usize = 0x80 + 24;
        const SIZE: usize = 0x4000;
        // Select a free aligned destination independently of the host slide.
        let (target, slot) = (0..64).find_map(|i| {
            let addr = 0x81_4000_0000 + i * 0x10000;
            ImageReservation::try_reserve(addr, SIZE).ok().map(|s| (addr, s))
        }).expect("a free test image slot");
        let mut img = build_synthetic_plugin_pe("app.exe", BASE, false, None, None, false);
        let check = |data: &[u8], base| validate_static_exe(&Pe::parse(data).unwrap(), base, SIZE);
        assert!(check(&img, BASE as usize).is_ok());
        assert!(check(&img, target).is_err()); // No fixups yet.
        let dir = OPT + 112 + IMAGE_DIRECTORY_ENTRY_BASERELOC * 8;
        img[dir..dir + 4].copy_from_slice(&0x2540u32.to_le_bytes());
        img[dir + 4..dir + 8].copy_from_slice(&12u32.to_le_bytes());
        img[0x940..0x944].copy_from_slice(&0x3000u32.to_le_bytes());
        img[0x944..0x948].copy_from_slice(&12u32.to_le_bytes());
        img[0x948..0x94a].copy_from_slice(&0xa060u16.to_le_bytes());
        img[0xa60..0xa68].copy_from_slice(&(BASE + 0x1000).to_le_bytes());
        assert!(check(&img, target).is_ok());
        for addr in [0, target + 1, 1 << 47, usize::MAX] {
            assert!(check(&img, addr).is_err());
        }
        for (offset, byte) in [(0x80 + 23, 0x20), (0x80 + 22, 0x23), (0x80 + 22, 0x02), (OPT + 70, 0), (0x949, 0x30)] {
            let mut invalid = img.clone();
            invalid[offset] = byte;
            assert!(check(&invalid, target).is_err(), "offset {offset:x}");
        }
        let root = std::env::temp_dir().join(format!("port-static-exe-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let file = root.join("app.exe");
        std::fs::write(&file, &img).unwrap();
        let l = Loader::new_instance(
            root.clone(), "C:\\Layout".into(), false, port_manifest::DllRoutingTable::default(), false,
        );
        let load = || l.load_static_exe(&file, "app.exe", "C:\\Layout\\app.exe".into(), target);
        assert!(load().is_err(), "silently chose a different base");
        l.adopt_aot_slot("app.exe", slot);
        let m = load().unwrap();
        assert_eq!(m.base, target);
        assert_eq!(unsafe { std::ptr::read_unaligned((m.base + 0x3060) as *const u64) }, target as u64 + 0x1000);
        // Only movable DLLs advance the cursor. Preserve Win64 alignment
        // even when the previous image ended on a 4 KiB boundary.
        assert_eq!(l.next_static_dll(&Pe::parse(&img).unwrap(), SIZE).unwrap(), None);
        img[0x80 + 23] = 0x20;
        img[OPT + 70] = 0;
        assert_eq!(l.next_static_dll(&Pe::parse(&img).unwrap(), SIZE).unwrap(), None);
        img[OPT + 70] = 0x40;
        let dll = Pe::parse(&img).unwrap();
        assert_eq!(l.next_static_dll(&dll, SIZE).unwrap(), Some(target + 0x10000));
        assert_eq!(l.next_static_dll(&dll, 0x14000).unwrap(), Some(target + 0x20000));
        assert_eq!(l.next_static_dll(&dll, SIZE).unwrap(), Some(target + 0x40000));
        *l.static_layout.get().unwrap().lock().unwrap() = (1 << 47) - 1;
        assert!(l.next_static_dll(&dll, SIZE).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn image_reservation_survives_setup_and_releases_mismatched_slots() {
        const SIZE: usize = 0x10000;
        assert!(ImageReservation::try_reserve(0, SIZE).is_err());
        assert!(ImageReservation::try_reserve(SIZE, 0).is_err());
        assert!(ImageReservation::try_reserve(usize::MAX - 1, SIZE).is_err());
        // Start with a window the kernel selected. Use the two halves to
        // check duplicate adoption and release without relying on ASLR.
        let base = unsafe {
            let p = libc::mmap(
                std::ptr::null_mut(), 2 * SIZE, libc::PROT_NONE,
                libc::MAP_PRIVATE | libc::MAP_ANON, -1, 0,
            );
            assert_ne!(p, libc::MAP_FAILED);
            assert_eq!(libc::munmap(p, 2 * SIZE), 0);
            p as usize
        };
        let first = ImageReservation::try_reserve(base, SIZE).unwrap();
        let second = ImageReservation::try_reserve(base + SIZE, SIZE).unwrap();
        let l = Loader::new_instance(
            std::env::temp_dir(),
            "C:\\ReserveTest".into(),
            false,
            port_manifest::DllRoutingTable::default(),
            false,
        );
        assert!(ImageReservation::try_reserve(base, SIZE).is_err());
        l.adopt_aot_slot("image.exe", first);
        l.adopt_aot_slot("image.exe", second);
        let second = ImageReservation::try_reserve(base + SIZE, SIZE).unwrap();
        assert!(second.activate(base, SIZE).is_none());
        let second = ImageReservation::try_reserve(base + SIZE, SIZE).unwrap();
        assert!(second.activate(base + SIZE, SIZE * 2).is_none());
        l.adopt_aot_slot("late.dll", ImageReservation::try_reserve(base + SIZE, SIZE).unwrap());
        assert_eq!(l.take_reserved_aot_slot("image.exe", base, SIZE), Some(base));
        assert_eq!(l.take_reserved_aot_slot("image.exe", base, SIZE), None);
        drop(l);
        let _released = ImageReservation::try_reserve(base + SIZE, SIZE).unwrap();
        // The image, unlike the unused DLL slot, still owns a writable mapping.
        assert!(ImageReservation::try_reserve(base, SIZE).is_err());
        unsafe {
            std::ptr::write_unaligned((base + 1) as *mut u32, 0xfeed_beef);
            assert_eq!(std::ptr::read_unaligned((base + 1) as *const u32), 0xfeed_beef);
            assert_eq!(libc::munmap(base as *mut libc::c_void, SIZE), 0);
        }
    }

    #[test]
    fn reserved_aot_slot_holds_preferred_base_until_plugin_loads() {
        let root = std::env::temp_dir().join(format!(
            "port-loader-reserve-slot-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();

        let dll_path = root.join("late_plugin.dll");
        let pe_bytes = build_synthetic_plugin_pe(
            "late_plugin.dll",
            0x1_7500_0000,
            true,
            None,
            None,
            false,
        );
        std::fs::write(&dll_path, &pe_bytes).unwrap();
        let (_, img_size, is_dll) = peek_pe_preferred_window(&dll_path).expect("peek PE");
        assert!(is_dll);
        assert!(img_size > 0);

        // Pick a free aligned virtual address to simulate a prewarmed AOT preferred base.
        let pref = unsafe {
            let p = libc::mmap(
                std::ptr::null_mut(),
                img_size,
                libc::PROT_NONE,
                libc::MAP_PRIVATE | libc::MAP_ANON,
                -1,
                0,
            );
            assert_ne!(p, libc::MAP_FAILED);
            libc::munmap(p, img_size);
            p as usize
        };

        let l = Loader::new_instance(
            root.clone(),
            "C:\\ReserveTest".into(),
            false,
            port_manifest::DllRoutingTable::default(),
            false,
        );
        assert!(l.reserve_aot_slot("late_plugin.dll", pref, img_size));

        // While reserved, another mmap at the same preferred address must not steal `pref`.
        unsafe {
            let probe = libc::mmap(
                pref as *mut libc::c_void,
                img_size,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE | libc::MAP_ANON,
                -1,
                0,
            );
            assert_ne!(probe, libc::MAP_FAILED);
            assert_ne!(probe as usize, pref, "reserved slot was stolen before LoadLibrary");
            libc::munmap(probe, img_size);
        }

        // Loading the plugin with matching `pref` upgrades the reservation in place.
        let m = l
            .load_pe(
                &dll_path,
                "late_plugin.dll",
                "C:\\ReserveTest\\late_plugin.dll".into(),
                Some(pref),
            )
            .expect("load_pe into reserved slot");
        assert_eq!(m.base, pref);
        assert_eq!(m.size, img_size);
        assert!(l.reserved_aot_slots.lock().unwrap().is_empty());

        let _ = std::fs::remove_dir_all(&root);
    }

    /// Minimal synthetic wrong-architecture PE fixture (e.g. 32-bit i386 PE32 `0x10b`
    /// or ARM64 PE32+ `0xaa64`).
    fn build_synthetic_wrong_arch_pe(machine: u16, magic: u16, is_dll: bool) -> Vec<u8> {
        let mut img = vec![0u8; 0x400];
        let w16 = |b: &mut [u8], o: usize, v: u16| b[o..o + 2].copy_from_slice(&v.to_le_bytes());
        let w32 = |b: &mut [u8], o: usize, v: u32| b[o..o + 4].copy_from_slice(&v.to_le_bytes());
        let w64 = |b: &mut [u8], o: usize, v: u64| b[o..o + 8].copy_from_slice(&v.to_le_bytes());

        img[0..2].copy_from_slice(b"MZ");
        let pe = 0x80usize;
        w32(&mut img, 0x3C, pe as u32);
        w32(&mut img, pe, 0x0000_4550);
        w16(&mut img, pe + 4, machine);
        w16(&mut img, pe + 6, 0);
        let opt_size: u16 = if magic == IMAGE_NT_OPTIONAL_HDR64_MAGIC { 240 } else { 224 };
        w16(&mut img, pe + 20, opt_size);
        w16(&mut img, pe + 22, if is_dll { 0x2022 } else { 0x0022 });

        let opt = pe + 24;
        w16(&mut img, opt, magic);
        if magic == IMAGE_NT_OPTIONAL_HDR64_MAGIC {
            w64(&mut img, opt + 24, 0x1_8000_0000);
            w32(&mut img, opt + 32, 0x1000);
            w32(&mut img, opt + 36, 0x200);
            w32(&mut img, opt + 56, 0x2000);
            w32(&mut img, opt + 60, 0x200);
            w32(&mut img, opt + 108, 16);
        } else {
            w32(&mut img, opt + 28, 0x1000_0000);
            w32(&mut img, opt + 32, 0x1000);
            w32(&mut img, opt + 36, 0x200);
            w32(&mut img, opt + 56, 0x2000);
            w32(&mut img, opt + 60, 0x200);
            w32(&mut img, opt + 92, 16);
        }
        img
    }

    #[test]
    fn wrong_arch_pe32_search_fallback_and_error_codes() {
        use w::kernel32::module::*;
        use w::LoaderOps as _;

        reset_dll_search_state();
        let root = std::env::temp_dir().join(format!(
            "port-loader-wrong-arch-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let app_dir = root.join("app");
        let later_dir = root.join("later");
        let user_dir = root.join("user");
        for d in [&app_dir, &later_dir, &user_dir] {
            std::fs::create_dir_all(d).unwrap();
        }
        w::path::add_mount("T:\\WrongArchTest", &root);
        w::path::set_cwd("T:\\WrongArchTest\\later");

        let pe32_bytes = build_synthetic_wrong_arch_pe(
            IMAGE_FILE_MACHINE_I386,
            IMAGE_NT_OPTIONAL_HDR32_MAGIC,
            true,
        );
        let arm64_bytes = build_synthetic_wrong_arch_pe(
            IMAGE_FILE_MACHINE_ARM64,
            IMAGE_NT_OPTIONAL_HDR64_MAGIC,
            true,
        );

        // Wrong-arch PE32 `dbghelp.dll` in app_dir (mirrors games shipping 32-bit dbghelp.dll).
        let app_dbghelp = app_dir.join("dbghelp.dll");
        std::fs::write(&app_dbghelp, &pe32_bytes).unwrap();
        // Wrong-arch PE32 and ARM64 DLLs with no 64-bit fallback or builtin.
        let app_only32 = app_dir.join("only32.dll");
        std::fs::write(&app_only32, &pe32_bytes).unwrap();
        let app_arm64 = app_dir.join("arm64_only.dll");
        std::fs::write(&app_arm64, &arm64_bytes).unwrap();
        let app_corrupt = app_dir.join("corrupt.dll");
        std::fs::write(&app_corrupt, b"not a valid PE binary").unwrap();

        // Wrong-arch in app_dir, valid AMD64 PE32+ in later search dirs (CWD and AddDllDirectory).
        std::fs::write(app_dir.join("shadowed_cwd.dll"), &pe32_bytes).unwrap();
        std::fs::write(
            later_dir.join("shadowed_cwd.dll"),
            build_synthetic_plugin_pe("shadowed_cwd.dll", 0x1_6B00_0000, true, None, None, false),
        )
        .unwrap();
        std::fs::write(app_dir.join("shadowed_user.dll"), &arm64_bytes).unwrap();
        std::fs::write(
            user_dir.join("shadowed_user.dll"),
            build_synthetic_plugin_pe("shadowed_user.dll", 0x1_6C00_0000, true, None, None, false),
        )
        .unwrap();

        // Valid AMD64 PE32+ EXE statically importing `dbghelp.dll!SymInitialize`.
        let exe_path = app_dir.join("uses_dbghelp.exe");
        std::fs::write(
            &exe_path,
            build_synthetic_plugin_pe(
                "uses_dbghelp.exe",
                0x1_4000_0000,
                false,
                Some(("dbghelp.dll", "SymInitialize")),
                None,
                false,
            ),
        )
        .unwrap();
        // Valid AMD64 PE32+ DLL statically importing `only32.dll!Nope`.
        std::fs::write(
            app_dir.join("needs_only32.dll"),
            build_synthetic_plugin_pe(
                "needs_only32.dll",
                0x1_6D00_0000,
                true,
                Some(("only32.dll", "Nope")),
                None,
                false,
            ),
        )
        .unwrap();
        // Valid AMD64 PE32+ plugin for prewarm enumeration check.
        std::fs::write(
            app_dir.join("valid_plugin.dll"),
            build_synthetic_plugin_pe("valid_plugin.dll", 0x1_6E00_0000, true, None, None, false),
        )
        .unwrap();

        // peek_pe_preferred_window must reject both PE32 and ARM64 PE32+.
        assert!(peek_pe_preferred_window(&app_dbghelp).is_none());
        assert!(peek_pe_preferred_window(&app_arm64).is_none());
        assert!(peek_pe_preferred_window(&exe_path).is_some());

        // 1. Static import resolution skips 32-bit `app_dir/dbghelp.dll` and falls back to builtin.
        {
            let l_static = Loader::new_instance(
                app_dir.clone(),
                "T:\\WrongArchTest\\app".into(),
                false,
                port_manifest::DllRoutingTable::new(),
                false,
            );
            let _exe = l_static
                .load_pe(
                    &exe_path,
                    "uses_dbghelp.exe",
                    "T:\\WrongArchTest\\app\\uses_dbghelp.exe".into(),
                    None,
                )
                .expect("static import of dbghelp.dll must skip 32-bit file and fall back to builtin");
            let dbg = l_static
                .find_loaded("dbghelp.dll")
                .expect("dbghelp.dll must be loaded");
            assert!(dbg.is_builtin(), "dbghelp.dll must resolve to builtin, not 32-bit guest PE");
            assert!(
                l_static
                    .get_proc_address(dbg.base, ProcName::Name("SymInitialize"))
                    .is_some(),
                "builtin dbghelp.dll must resolve SymInitialize"
            );
        }

        // 2. Dynamic LoadLibrary tests on a fresh Loader (dbghelp.dll not preloaded yet).
        let l = Loader::new_instance(
            app_dir.clone(),
            "T:\\WrongArchTest\\app".into(),
            false,
            port_manifest::DllRoutingTable::new(),
            false,
        );

        // 2a. Bare LoadLibraryEx with APPLICATION_DIR only (no SYSTEM32) skips 32-bit dbghelp.dll
        //     and does NOT fall back to builtin -> ERROR_MOD_NOT_FOUND.
        assert_eq!(
            l.load_library("dbghelp.dll", LOAD_LIBRARY_SEARCH_APPLICATION_DIR),
            Err(w::types::err::ERROR_MOD_NOT_FOUND)
        );

        // 2b. Explicit-path LoadLibrary of 32-bit dbghelp.dll -> ERROR_BAD_EXE_FORMAT (193),
        //     never silently redirected to builtin.
        assert_eq!(
            l.load_library("T:\\WrongArchTest\\app\\dbghelp.dll", 0),
            Err(ERROR_BAD_EXE_FORMAT)
        );
        assert_eq!(
            l.load_library("T:\\WrongArchTest\\app\\only32.dll", 0),
            Err(ERROR_BAD_EXE_FORMAT)
        );
        assert_eq!(
            l.load_library("T:\\WrongArchTest\\app\\arm64_only.dll", 0),
            Err(ERROR_BAD_EXE_FORMAT)
        );
        assert_eq!(
            l.load_library("T:\\WrongArchTest\\app\\corrupt.dll", 0),
            Err(ERROR_BAD_EXE_FORMAT)
        );
        // Explicit path that does not exist -> ERROR_MOD_NOT_FOUND (126).
        assert_eq!(
            l.load_library("T:\\WrongArchTest\\app\\missing_explicit.dll", 0),
            Err(w::types::err::ERROR_MOD_NOT_FOUND)
        );

        // 2c. Bare LoadLibrary("dbghelp.dll") skips 32-bit file in app_dir and falls back to builtin.
        let h_dbg = l
            .load_library("dbghelp.dll", 0)
            .expect("bare LoadLibrary(dbghelp.dll) must fall back to builtin");
        let dbg_mod = l.module_by_base(h_dbg).expect("builtin module record");
        assert!(dbg_mod.is_builtin());

        // 2d. Bare LoadLibrary of wrong-arch-only DLLs (no later valid copy, no builtin) -> ERROR_MOD_NOT_FOUND.
        assert_eq!(
            l.load_library("only32.dll", 0),
            Err(w::types::err::ERROR_MOD_NOT_FOUND)
        );
        assert_eq!(
            l.load_library("arm64_only.dll", 0),
            Err(w::types::err::ERROR_MOD_NOT_FOUND)
        );

        // 2e. Bare LoadLibrary skips wrong-arch candidate in app_dir and continues search to CWD.
        let h_cwd = l
            .load_library("shadowed_cwd.dll", 0)
            .expect("bare LoadLibrary must skip 32-bit app_dir candidate and load 64-bit CWD candidate");
        let cwd_mod = l.module_by_base(h_cwd).unwrap();
        assert!(!cwd_mod.is_builtin());
        assert_eq!(
            cwd_mod.host_path.as_deref(),
            Some(
                std::fs::canonicalize(later_dir.join("shadowed_cwd.dll"))
                    .unwrap()
                    .as_path()
            )
        );

        // 2f. Bare LoadLibraryEx with DEFAULT_DIRS + AddDllDirectory skips ARM64 app_dir candidate
        //     and continues search to user_dir.
        let user_w = w::strings::to_wide_z("T:\\WrongArchTest\\user");
        let cookie = unsafe { AddDllDirectory(user_w.as_ptr()) };
        assert!(!cookie.is_null());
        let h_user = l
            .load_library("shadowed_user.dll", LOAD_LIBRARY_SEARCH_DEFAULT_DIRS)
            .expect("DEFAULT_DIRS must skip ARM64 app_dir candidate and load AMD64 user_dir candidate");
        let user_mod = l.module_by_base(h_user).unwrap();
        assert_eq!(
            user_mod.host_path.as_deref(),
            Some(
                std::fs::canonicalize(user_dir.join("shadowed_user.dll"))
                    .unwrap()
                    .as_path()
            )
        );
        assert_eq!(unsafe { RemoveDllDirectory(cookie) }, w::types::TRUE);

        // 2g. Dynamic LoadLibrary of a 64-bit DLL whose static dependency only exists as 32-bit
        //     fails cleanly with ERROR_MOD_NOT_FOUND.
        assert_eq!(
            l.load_library("needs_only32.dll", 0),
            Err(w::types::err::ERROR_MOD_NOT_FOUND)
        );

        // 3. Prewarm bundled plugin enumeration skips 32-bit PE32 / ARM64 / corrupt files without error
        //    while still mapping valid PE32+ plugins.
        let manifest = port_manifest::GameManifest::parse(
            r#"
[runtime]
bundled_plugins = ["dbghelp.dll", "arm64_only.dll", "corrupt.dll", "valid_plugin.dll"]
"#,
        );
        let l_pw = Loader::new_instance(
            app_dir.clone(),
            "T:\\WrongArchTest\\app".into(),
            false,
            manifest.routing_table(&[], None),
            false,
        );
        let mapped = l_pw.prewarm_map_bundled_plugins(&exe_path, Some(&manifest));
        let mapped_names: Vec<&str> = mapped.iter().map(|m| m.name.as_str()).collect();
        assert!(mapped_names.contains(&"valid_plugin.dll"), "got {mapped_names:?}");
        assert!(!mapped_names.contains(&"dbghelp.dll"), "32-bit dbghelp.dll must not be mapped as guest PE");
        assert!(!mapped_names.contains(&"only32.dll"), "32-bit only32.dll must not be mapped");
        assert!(!mapped_names.contains(&"arm64_only.dll"), "ARM64 DLL must not be mapped");
        assert!(!mapped_names.contains(&"corrupt.dll"), "corrupt DLL must not be mapped");

        reset_dll_search_state();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn native_authoritative_tombstone_blocks_guest_pe_and_builtin_fallback() {
        let root = std::env::temp_dir().join(format!(
            "port-loader-native-tombstone-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();

        // Place a real guest PE DLL in game_dir.
        let guest_dll = root.join("child_tombstone_pe.dll");
        std::fs::write(&guest_dll, b"MZ\x90\x00").unwrap();

        // Simulate a child runner started with `--pe` and NO manifest (empty default routing).
        let default_routing = port_manifest::GameManifest::default().routing_table(&[], None);
        let l = Loader::new_instance(
            root.clone(),
            "T:\\TombstoneTest".into(),
            false,
            default_routing,
            false,
        );

        // Before claiming the DLL as native-authoritative, the guest PE is classified as GameDir.
        assert!(
            matches!(l.classify("child_tombstone_pe.dll"), Some(Source::GameDir(_))),
            "unclaimed guest PE should classify as GameDir"
        );

        // Propagate a parent native-binding claim via the exact PORT_CHILD_PROTECTED_NATIVE format.
        let encoded = w::process::encode_env_list(&[(
            "N".to_string(),
            "child_tombstone_pe.dll".to_string(),
        )]);
        assert_eq!(w::path::apply_encoded_protected_native(&encoded), 1);

        // Now even with default/empty child routing and a guest PE present on disk,
        // classify must fail closed (None), refusing guest PE fallback.
        assert!(
            l.classify("child_tombstone_pe.dll").is_none(),
            "inherited native-authoritative claim must refuse guest PE fallback"
        );
        assert!(
            l.classify("T:\\TombstoneTest\\child_tombstone_pe.dll").is_none(),
            "explicit-path load of claimed DLL must also fail closed"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn static_tls_callbacks_only_zero_template_and_live_callback_table() {
        use w::LoaderOps as _;

        let root = std::env::temp_dir().join(format!(
            "port-loader-tls-conformance-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();

        let w32 = |b: &mut [u8], o: usize, v: u32| b[o..o + 4].copy_from_slice(&v.to_le_bytes());
        let w64 = |b: &mut [u8], o: usize, v: u64| b[o..o + 8].copy_from_slice(&v.to_le_bytes());

        // 1. Callbacks-only TLS DLL: AddressOfIndex == 0, Start/End == 0, AddressOfCallBacks != 0.
        //    - DllMain @ 0x1000 increments [base+0x3000] and returns 1.
        //    - TLS callback 1 @ 0x1020 adds edx (reason) to [base+0x3004] and returns.
        //    - TLS callback 2 @ 0x1040 adds edx (reason) to [base+0x300C] and returns.
        //    Callback array lives in writable `.data` @ 0x3060 so we can patch it live after load!
        let mut cb_only =
            build_synthetic_plugin_pe("tls_cb_only.dll", 0x1_7600_0000, true, None, None, true);
        // DllMain @ file 0x200 (RVA 0x1000): inc dword ptr [rip+0x1FFA]; mov eax, 1; ret
        // RIP after `FF 05 disp32` (6 bytes) is 0x1006 -> 0x3000 - 0x1006 = 0x1FFA.
        let dllmain_inc: &[u8] = &[0xFF, 0x05, 0xFA, 0x1F, 0x00, 0x00, 0xB8, 0x01, 0x00, 0x00, 0x00, 0xC3];
        cb_only[0x200..0x200 + dllmain_inc.len()].copy_from_slice(dllmain_inc);
        // TLS cb1 @ file 0x220 (RVA 0x1020): add dword ptr [rip+0x1FDE], edx; ret
        // RIP after `01 15 disp32` (6 bytes) is 0x1026 -> 0x3004 - 0x1026 = 0x1FDE.
        let cb1_add: &[u8] = &[0x01, 0x15, 0xDE, 0x1F, 0x00, 0x00, 0xC3];
        cb_only[0x220..0x220 + cb1_add.len()].copy_from_slice(cb1_add);
        // TLS cb2 @ file 0x240 (RVA 0x1040): add dword ptr [rip+0x1FC6], edx; ret
        // RIP after `01 15 disp32` (6 bytes) is 0x1046 -> 0x300C - 0x1046 = 0x1FC6.
        let cb2_add: &[u8] = &[0x01, 0x15, 0xC6, 0x1F, 0x00, 0x00, 0xC3];
        cb_only[0x240..0x240 + cb2_add.len()].copy_from_slice(cb2_add);

        // TLS directory @ file 0x780 (RVA 0x2380): zero Start/End/Index, callbacks @ 0x3060
        w64(&mut cb_only, 0x780, 0); // StartAddressOfRawData
        w64(&mut cb_only, 0x788, 0); // EndAddressOfRawData
        w64(&mut cb_only, 0x790, 0); // AddressOfIndex == 0
        w64(&mut cb_only, 0x798, 0x1_7600_0000 + 0x3060); // AddressOfCallBacks in .data
        w32(&mut cb_only, 0x7A0, 0); // SizeOfZeroFill
        // Callback array in `.data` @ file 0xA60 (RVA 0x3060): initially [cb1, 0]
        w64(&mut cb_only, 0xA60, 0x1_7600_0000 + 0x1020);
        w64(&mut cb_only, 0xA68, 0);
        w32(&mut cb_only, 0xA0C, 0); // cb2 accumulator = 0
        std::fs::write(root.join("tls_cb_only.dll"), &cb_only).unwrap();

        // 2. Zero-template static TLS DLL: AddressOfIndex != 0, Start/End == 0, SizeOfZeroFill = 32.
        let mut zero_tpl =
            build_synthetic_plugin_pe("tls_zero_tpl.dll", 0x1_7700_0000, true, None, None, true);
        w64(&mut zero_tpl, 0x780, 0); // StartAddressOfRawData == 0
        w64(&mut zero_tpl, 0x788, 0); // EndAddressOfRawData == 0
        w64(&mut zero_tpl, 0x790, 0x1_7700_0000 + 0x3010); // AddressOfIndex
        w64(&mut zero_tpl, 0x798, 0); // No callbacks
        w32(&mut zero_tpl, 0x7A0, 32); // SizeOfZeroFill = 32
        w32(&mut zero_tpl, 0xA10, 0xDEAD_BEEF); // Sentinel overwritten by allocated TLS index
        std::fs::write(root.join("tls_zero_tpl.dll"), &zero_tpl).unwrap();

        let l = Loader::new_instance(
            root.clone(),
            "C:\\TlsTest".into(),
            false,
            port_manifest::DllRoutingTable::new(),
            false,
        );

        let h_cb = l
            .load_library("tls_cb_only.dll", 0)
            .expect("callbacks-only TLS DLL must load without writing address 0");
        let m_cb = l.module_by_base(h_cb).unwrap();
        assert!(!m_cb.has_static_tls(), "index_va == 0 must not allocate static TLS");
        unsafe {
            assert_eq!(std::ptr::read_unaligned((h_cb + 0x3000) as *const u32), 1, "DllMain PROCESS_ATTACH");
            assert_eq!(std::ptr::read_unaligned((h_cb + 0x3004) as *const u32), 1, "cb1 PROCESS_ATTACH (reason=1)");
            assert_eq!(std::ptr::read_unaligned((h_cb + 0x300C) as *const u32), 0, "cb2 not yet registered");
        }

        // DisableThreadLibraryCalls must SUCCEED on callbacks-only DLL (no static TLS),
        // disabling DllMain thread notifications while preserving live TLS callbacks!
        let flags = |module: &Module| {
            let entry = module.ldr.load(Ordering::Acquire) as *mut teb::LdrEntry;
            assert!(!entry.is_null());
            unsafe { AtomicU32::from_ptr(&raw mut (*entry).flags).load(Ordering::Relaxed) }
        };
        let initial_flags = flags(&m_cb);
        assert_eq!(initial_flags & 0x40000, 0);
        assert!(l.disable_thread_library_calls(h_cb));
        assert_eq!(flags(&m_cb), initial_flags | 0x40000);

        // Append cb2 dynamically into the mapped callback table in memory!
        unsafe {
            std::ptr::write_unaligned((h_cb + 0x3068) as *mut u64, (h_cb + 0x1040) as u64);
            std::ptr::write_unaligned((h_cb + 0x3070) as *mut u64, 0u64);
        }

        // Load zero-template static TLS DLL and verify DisableThreadLibraryCalls FAILS on it.
        let h_zt = l
            .load_library("tls_zero_tpl.dll", 0)
            .expect("zero-template static TLS DLL must load");
        let m_zt = l.module_by_base(h_zt).unwrap();
        assert!(m_zt.has_static_tls());
        let allocated_idx = unsafe { std::ptr::read_unaligned((h_zt + 0x3010) as *const u32) };
        assert_ne!(allocated_idx, 0xDEAD_BEEF, "TLS index must be written");
        assert!(
            !l.disable_thread_library_calls(h_zt),
            "DisableThreadLibraryCalls must fail for DLLs with static TLS"
        );
        assert!(!l.disable_thread_library_calls(0));
        assert!(!l.disable_thread_library_calls(h_cb | 1));
        assert_eq!(flags(&m_zt) & 0x40000, 0);

        // Simulate thread attach & detach on a scratch TEB:
        // - tls_zero_tpl must allocate a zeroed 32-byte TLS block without UB.
        // - tls_cb_only must NOT run DllMain (thread_calls == false), MUST run BOTH cb1 and live-patched cb2!
        let fake_teb = unsafe { libc::calloc(1, teb::TEB_SIZE) as *mut u8 };
        l.thread_attach(fake_teb, false);
        unsafe {
            let arr = teb::field::<usize>(fake_teb, teb::off::TLS_POINTER) as *const *const u8;
            assert!(!arr.is_null());
            let blk = *arr.add(allocated_idx as usize);
            assert!(!blk.is_null(), "zero-template static TLS block must be allocated");
            assert_eq!(std::slice::from_raw_parts(blk, 32), &[0u8; 32]);
            // DllMain still ran only once (PROCESS_ATTACH), NOT THREAD_ATTACH!
            assert_eq!(std::ptr::read_unaligned((h_cb + 0x3000) as *const u32), 1);
            // cb1 got reason=1 + reason=2 = 3; live-patched cb2 got reason=2!
            assert_eq!(std::ptr::read_unaligned((h_cb + 0x3004) as *const u32), 3);
            assert_eq!(std::ptr::read_unaligned((h_cb + 0x300C) as *const u32), 2);
        }
        l.thread_detach(fake_teb);
        unsafe {
            assert_eq!(std::ptr::read_unaligned((h_cb + 0x3000) as *const u32), 1);
            // cb1 got +3 (DLL_THREAD_DETACH) -> 6; cb2 got +3 -> 5!
            assert_eq!(std::ptr::read_unaligned((h_cb + 0x3004) as *const u32), 6);
            assert_eq!(std::ptr::read_unaligned((h_cb + 0x300C) as *const u32), 5);
            teb::free_teb(fake_teb);
        }

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn load_config_security_cookie_init_dllmain_rollback_and_free_library_bounds() {
        use w::LoaderOps as _;

        let root = std::env::temp_dir().join(format!(
            "port-loader-cookie-rollback-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();

        let w32 = |b: &mut [u8], o: usize, v: u32| b[o..o + 4].copy_from_slice(&v.to_le_bytes());
        let w64 = |b: &mut [u8], o: usize, v: u64| b[o..o + 8].copy_from_slice(&v.to_le_bytes());

        // Helper to add a LoadConfig directory @ RVA 0x2520 (file 0x920) pointing SecurityCookie
        // into read-only `.rdata` @ RVA 0x25E0 (file 0x9E0).
        let with_cookie = |mut pe: Vec<u8>, base: u64, initial_cookie: u64| -> Vec<u8> {
            let opt = 0x80 + 24;
            // DataDirectory[10] (LoadConfig)
            w32(&mut pe, opt + 112 + 10 * 8, 0x2520);
            w32(&mut pe, opt + 112 + 10 * 8 + 4, 0x70);
            w32(&mut pe, 0x920, 0x70); // Size
            w64(&mut pe, 0x920 + 0x58, base + 0x25E0); // SecurityCookie VA in .rdata
            w64(&mut pe, 0x9E0, initial_cookie);
            pe
        };

        let default_cookie_pe = with_cookie(
            build_synthetic_plugin_pe("cookie_default.dll", 0x1_7800_0000, true, None, None, false),
            0x1_7800_0000,
            DEFAULT_SECURITY_COOKIE_64,
        );
        let custom_cookie: u64 = 0x0000_1122_3344_5566;
        let custom_cookie_pe = with_cookie(
            build_synthetic_plugin_pe("cookie_custom.dll", 0x1_7900_0000, true, None, None, false),
            0x1_7900_0000,
            custom_cookie,
        );

        // Failing DllMain DLL: returns FALSE (0).
        let mut fail_dll =
            build_synthetic_plugin_pe("fail_init.dll", 0x1_7A00_0000, true, None, None, false);
        // DllMain @ file 0x200: xor eax, eax; ret
        fail_dll[0x200..0x203].copy_from_slice(&[0x31, 0xC0, 0xC3]);

        std::fs::write(root.join("cookie_default.dll"), &default_cookie_pe).unwrap();
        std::fs::write(root.join("cookie_custom.dll"), &custom_cookie_pe).unwrap();
        std::fs::write(root.join("fail_init.dll"), &fail_dll).unwrap();

        let l = Loader::new_instance(
            root.clone(),
            "C:\\CookieTest".into(),
            false,
            port_manifest::DllRoutingTable::new(),
            false,
        );

        // 1. Default x64 cookie in `.rdata` is randomized with upper 16 bits cleared.
        let h_def = l.load_library("cookie_default.dll", 0).unwrap();
        let got_def = unsafe { std::ptr::read_unaligned((h_def + 0x25E0) as *const u64) };
        assert_ne!(got_def, 0);
        assert_ne!(got_def, DEFAULT_SECURITY_COOKIE_64);
        assert_eq!(got_def >> 48, 0, "x64 security cookie must keep top 16 bits zero");

        // 2. Custom non-default cookie is left untouched.
        let h_cust = l.load_library("cookie_custom.dll", 0).unwrap();
        let got_cust = unsafe { std::ptr::read_unaligned((h_cust + 0x25E0) as *const u64) };
        assert_eq!(got_cust, custom_cookie);

        // 3. DllMain returning FALSE rolls back module registration & PEB->Ldr entry.
        assert_eq!(
            l.load_library("fail_init.dll", 0),
            Err(w::types::err::ERROR_DLL_INIT_FAILED)
        );
        assert!(
            l.get_module_handle(Some("fail_init.dll")).is_none(),
            "failed DLL must not remain registered"
        );
        assert!(l.find_loaded("fail_init.dll").is_none());

        // 4. FreeLibrary never underflows refs (0 -> u32::MAX) and fails on excess frees.
        let h_def2 = l.load_library("cookie_default.dll", 0).unwrap();
        assert_eq!(h_def, h_def2);
        let m_def = l.module_by_base(h_def).unwrap();
        assert_eq!(m_def.refs.load(Ordering::Acquire), 2);
        assert!(l.free_library(h_def));
        assert_eq!(m_def.refs.load(Ordering::Acquire), 1);
        assert!(l.free_library(h_def));
        assert_eq!(m_def.refs.load(Ordering::Acquire), 0);
        assert!(
            !l.free_library(h_def),
            "excess FreeLibrary must return false instead of underflowing"
        );
        assert_eq!(m_def.refs.load(Ordering::Acquire), 0);
        assert!(!l.free_library(0));

        // A stale image base and a tagged datafile handle cannot be pinned.
        assert!(!l.is_module_live(0));
        assert!(!l.is_module_live(h_def));
        assert!(!l.is_module_live(h_cust | 1));
        assert!(l.is_module_live(h_cust));
        assert!(!l.is_builtin_module(h_cust));
        assert!(!l.add_ref_module(0, false));
        assert!(!l.add_ref_module(h_def, false));
        assert!(!l.add_ref_module(h_def, true));
        assert!(!l.add_ref_module(h_cust | 1, true));
        assert!(!l.add_ref_module(h_cust + 0x1000, false));
        let live = l.module_by_base(h_cust).unwrap();
        assert_eq!(l.module_image_info(h_def), None);
        assert_eq!(l.module_image_info(h_cust + 1), None);
        assert_eq!(l.module_image_info(h_cust), Some((live.size as u32, live.entry())));
        assert!(l.add_ref_module(h_cust, false));
        assert_eq!(live.refs.load(Ordering::Acquire), 2);
        assert!(l.free_library(h_cust));
        assert_eq!(live.refs.load(Ordering::Acquire), 1);
        assert!(l.add_ref_module(h_cust, true));
        assert_eq!(l.module_image_info(h_def), None);
        assert_eq!(l.module_image_info(h_cust + 1), None);
        assert_eq!(l.module_image_info(h_cust), Some((live.size as u32, live.entry())));
        assert!(l.add_ref_module(h_cust, false));
        assert!(l.free_library(h_cust));
        assert_eq!(live.refs.load(Ordering::Acquire), PINNED_REF);
        let entries = l.loaded_module_entries();
        assert!(!entries.iter().any(|&(base, _, _)| base == h_def));
        assert!(entries.contains(&(h_cust, live.ldr.load(Ordering::Acquire), u16::MAX)));

        // 5. Pinned core builtin (ntdll.dll) survives repeated FreeLibrary without decrementing.
        let h_nt = l.get_module_handle(Some("ntdll.dll")).unwrap();
        let m_nt = l.module_by_base(h_nt).unwrap();
        assert_eq!(m_nt.refs.load(Ordering::Acquire), PINNED_REF);
        assert!(l.free_library(h_nt));
        assert!(l.free_library(h_nt));
        assert_eq!(m_nt.refs.load(Ordering::Acquire), PINNED_REF);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn explicit_guest_dll_path_survives_more_specific_application_mount() {
        use w::LoaderOps as _;

        let root = std::env::temp_dir().join(format!("loader-alias-{}", std::process::id()));
        let app = root.join("Windows/System32");
        std::fs::create_dir_all(&app).unwrap();
        let image = app.join("alias_plugin.dll");
        std::fs::write(
            &image,
            build_synthetic_plugin_pe("alias_plugin.dll", 0x1_7E00_0000, true, None, None, false),
        ).unwrap();
        w::path::add_mount(r"T:\AliasRoot", &root);
        w::path::add_mount(r"T:\AliasApp", &app);
        let explicit = r"T:\AliasRoot\Windows\System32\alias_plugin.dll";
        assert_eq!(w::path::to_win(&image).as_deref(), Some(r"T:\AliasApp\alias_plugin.dll"));
        let loader = Loader::new_instance(
            app, r"T:\AliasApp".into(), false, port_manifest::DllRoutingTable::new(), false,
        );
        let base = loader.load_library(explicit, 0).unwrap();
        assert_eq!(loader.module_path(Some(base)).as_deref(), Some(explicit));
        assert!(loader.loaded_modules().iter().any(|(h, _, name)| *h == base && name == explicit));
        assert!(loader.free_library(base));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn load_verified_library_checks_identity_symlinks_and_maps_inspected_bytes() {
        use std::io::Write as _;
        use std::os::unix::fs::MetadataExt as _;
        use w::kernel32::module::reset_dll_search_state;
        use w::LoaderOps as _;

        reset_dll_search_state();
        let root = std::env::temp_dir().join(format!(
            "port-loader-verified-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let app_dir = root.join("app");
        std::fs::create_dir_all(&app_dir).unwrap();
        w::path::add_mount("T:\\VerifiedTest", &root);

        let mut pe_v1 = build_synthetic_plugin_pe(
            "verified.dll",
            0x1_7B00_0000,
            true,
            None,
            None,
            true,
        );
        pe_v1[0xA08..0xA0C].copy_from_slice(&0x1122_3344u32.to_le_bytes());

        let verified_path = app_dir.join("verified.dll");
        let other_path = app_dir.join("other.dll");
        let stale_path = app_dir.join("stale.dll");
        let missing_dep_path = app_dir.join("missing_dep_verified.dll");
        let dbghelp_path = app_dir.join("dbghelp.dll");

        std::fs::write(&verified_path, &pe_v1).unwrap();
        std::fs::write(&other_path, &pe_v1).unwrap();
        std::fs::write(&stale_path, &pe_v1).unwrap();
        let missing_dep_pe = build_synthetic_plugin_pe(
            "missing_dep_verified.dll",
            0x1_7C00_0000,
            true,
            Some(("no_such_verified_dep.dll", "Missing")),
            None,
            false,
        );
        std::fs::write(&missing_dep_path, &missing_dep_pe).unwrap();
        let dbghelp_pe = build_synthetic_plugin_pe(
            "dbghelp.dll",
            0x1_7D00_0000,
            true,
            None,
            None,
            false,
        );
        std::fs::write(&dbghelp_path, &dbghelp_pe).unwrap();

        let l = Loader::new_instance(
            app_dir.clone(),
            "T:\\VerifiedTest\\app".into(),
            false,
            port_manifest::DllRoutingTable::new(),
            false,
        );

        let verified_file = std::fs::File::open(&verified_path).unwrap();
        let other_file = std::fs::File::open(&other_path).unwrap();

        // 1. Bare, relative, builtin-named, and unmapped paths must fail without fallback or search.
        assert_eq!(
            l.load_verified_library("verified.dll", &verified_file, pe_v1.clone()),
            Err(w::types::err::ERROR_INVALID_PARAMETER)
        );
        assert_eq!(
            l.load_verified_library("app\\verified.dll", &verified_file, pe_v1.clone()),
            Err(w::types::err::ERROR_INVALID_PARAMETER)
        );
        assert_eq!(
            l.load_verified_library("kernel32.dll", &verified_file, pe_v1.clone()),
            Err(w::types::err::ERROR_INVALID_PARAMETER)
        );
        assert_eq!(
            l.load_verified_library(
                "T:\\VerifiedTest\\app\\does_not_exist.dll",
                &verified_file,
                pe_v1.clone(),
            ),
            Err(w::types::err::ERROR_MOD_NOT_FOUND)
        );

        // 2. Identity (dev/ino) mismatch between explicit guest path and open File is rejected before DllMain.
        assert_eq!(
            l.load_verified_library(
                "T:\\VerifiedTest\\app\\verified.dll",
                &other_file,
                pe_v1.clone(),
            ),
            Err(w::types::err::ERROR_ACCESS_DENIED)
        );
        assert!(l.modules().is_empty());

        // 3. Stale File whose path was atomically replaced by a new inode is rejected before DllMain.
        let stale_file = std::fs::File::open(&stale_path).unwrap();
        let stale_moved = app_dir.join("stale_moved.dll");
        std::fs::rename(&stale_path, &stale_moved).unwrap();
        std::fs::copy(&stale_moved, &stale_path).unwrap();
        assert_eq!(
            l.load_verified_library(
                "T:\\VerifiedTest\\app\\stale.dll",
                &stale_file,
                pe_v1.clone(),
            ),
            Err(w::types::err::ERROR_ACCESS_DENIED)
        );
        assert!(l.modules().is_empty());

        // 4. Final leaf symlink and intermediate directory symlink are strictly rejected even when target matches dev/ino.
        std::os::unix::fs::symlink(&verified_path, app_dir.join("leaf_link.dll")).unwrap();
        std::os::unix::fs::symlink(&app_dir, root.join("dir_link")).unwrap();
        assert_eq!(
            l.load_verified_library(
                "T:\\VerifiedTest\\app\\leaf_link.dll",
                &verified_file,
                pe_v1.clone(),
            ),
            Err(w::types::err::ERROR_ACCESS_DENIED)
        );
        assert_eq!(
            l.load_verified_library(
                "T:\\VerifiedTest\\dir_link\\verified.dll",
                &verified_file,
                pe_v1.clone(),
            ),
            Err(w::types::err::ERROR_ACCESS_DENIED)
        );
        assert!(l.modules().is_empty());

        // 5. Missing static dependency is rejected strictly before mapping/DllMain.
        let missing_dep_file = std::fs::File::open(&missing_dep_path).unwrap();
        assert_eq!(
            l.load_verified_library(
                "T:\\VerifiedTest\\app\\missing_dep_verified.dll",
                &missing_dep_file,
                missing_dep_pe,
            ),
            Err(w::types::err::ERROR_MOD_NOT_FOUND)
        );
        assert!(l.modules().is_empty());

        // 6. Overwriting the same inode in place after inspection proves exact inspected `bytes`
        //    are mapped without path-reopening, while preserving identity, TLS/DllMain init, and refcounts.
        let expected_meta = verified_file.metadata().unwrap();
        let expected_id = (expected_meta.dev(), expected_meta.ino());
        let mut pe_disk_mutated = pe_v1.clone();
        pe_disk_mutated[0xA08..0xA0C].copy_from_slice(&0xDEAD_BEEFu32.to_le_bytes());
        {
            let mut wfile = std::fs::OpenOptions::new()
                .write(true)
                .open(&verified_path)
                .unwrap();
            wfile.write_all(&pe_disk_mutated).unwrap();
        }
        assert_eq!(
            std::fs::symlink_metadata(&verified_path).unwrap().ino(),
            expected_id.1
        );

        let h1 = l
            .load_verified_library(
                "T:\\VerifiedTest\\app\\verified.dll",
                &verified_file,
                pe_v1.clone(),
            )
            .expect("verified load must map exact inspected bytes");
        assert!(l.is_module_live(h1));
        assert!(!l.is_builtin_module(h1));
        assert_eq!(l.mapped_image_identity(h1 + 0x1000), Some(expected_id));
        unsafe {
            assert_eq!(std::ptr::read_unaligned((h1 + 0x3000) as *const u32), 1);
            assert_eq!(std::ptr::read_unaligned((h1 + 0x3004) as *const u32), 1);
            assert_eq!(
                std::ptr::read_unaligned((h1 + 0x3008) as *const u32),
                0x1122_3344
            );
        }

        // A second inspection of the same inode can produce different bytes.
        assert_eq!(
            l.load_verified_library(
                "T:\\VerifiedTest\\app\\verified.dll",
                &verified_file,
                pe_disk_mutated,
            ),
            Err(ERROR_BAD_EXE_FORMAT)
        );
        assert_eq!(l.module_by_base(h1).unwrap().refs.load(Ordering::Acquire), 1);
        // Duplicate load of the exact same verified file bumps refcount without re-mapping.
        let h2 = l
            .load_verified_library(
                "T:\\VerifiedTest\\app\\verified.dll",
                &verified_file,
                pe_v1,
            )
            .expect("duplicate verified load must reuse loaded module");
        assert_eq!(h2, h1);
        assert_eq!(l.module_by_base(h1).unwrap().refs.load(Ordering::Acquire), 2);
        assert!(l.free_library(h1));
        assert_eq!(l.module_by_base(h1).unwrap().refs.load(Ordering::Acquire), 1);

        // 7. Explicit guest path whose basename matches a builtin maps the verified guest PE (never builtin).
        let dbghelp_file = std::fs::File::open(&dbghelp_path).unwrap();
        let dbghelp_meta = dbghelp_file.metadata().unwrap();
        let dbghelp_id = (dbghelp_meta.dev(), dbghelp_meta.ino());
        let h_dbg = l
            .load_verified_library(
                "T:\\VerifiedTest\\app\\dbghelp.dll",
                &dbghelp_file,
                dbghelp_pe,
            )
            .expect("explicit verified guest PE must not redirect to builtin");
        assert!(!l.is_builtin_module(h_dbg));
        assert_eq!(l.mapped_image_identity(h_dbg), Some(dbghelp_id));

        reset_dll_search_state();
        let _ = std::fs::remove_dir_all(&root);
    }
}
