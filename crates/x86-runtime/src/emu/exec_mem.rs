//! Executable-memory policy (`MAP_JIT` vs static read-only signed code) and
//! the [`StaticAotRegistry`] for pre-linked Mach-O `.o` AOT modules.
//!
//! # Why this module exists
//!
//! * On macOS Apple Silicon, `mmap(..., PROT_READ|PROT_WRITE|PROT_EXEC, MAP_JIT)`
//!   and `pthread_jit_write_protect_np` allow per-thread JIT translation and
//!   runtime-relocated `.aot` block caches.
//! * On iOS (non-jailbroken App Store / TestFlight / sideloaded `.ipa` without
//!   dynamic-codesigning entitlements), `MAP_JIT` fails with `EPERM` and
//!   `pthread_jit_write_protect_np` is not even exported in the iOS SDK.
//!
//! Centralizing all executable-memory operations here keeps W^X enforcement
//! clean across macOS and iOS:
//! 1. [`jit_writable`] probes `MAP_JIT` once (honoring `PORT_EXEC_MODE`).
//! 2. [`jit_write_protect`] calls `pthread_jit_write_protect_np` directly on
//!    macOS and resolves it lazily via `dlsym` on iOS (never failing link time
//!    on `aarch64-apple-ios` or `aarch64-apple-ios-sim`).
//! 3. [`register_static_aot_desc`] / [`port_static_aot_register_desc`] /
//!    [`bind_static_aot_module`] / [`lookup_static_aot`] provide a first-class,
//!    zero-`MAP_JIT` execution registry for statically linked, Apple-signed
//!    ARM64 `__TEXT` AOT modules (Milestone #2).

use std::ffi::{c_char, CStr};
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};

/// Execution backend policy (`PORT_EXEC_MODE`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecMode {
    /// Probe `MAP_JIT` at startup: use JIT/AOT when writable, otherwise run
    /// registered static AOT modules + pure-Rust interpreter.
    Auto,
    /// Prefer dynamic `MAP_JIT` (falls back cleanly if `mmap(MAP_JIT)` fails).
    JitWritable,
    /// Forbid `MAP_JIT`: use only statically linked signed AOT modules and the
    /// pure-Rust interpreter (matches locked-down iOS production builds).
    StaticAotOnly,
    /// Pure-Rust interpreter only (no `MAP_JIT` and no static AOT dispatch).
    InterpreterOnly,
}

impl ExecMode {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "" | "auto" => Some(Self::Auto),
            "jit" | "jit-writable" | "dynamic" => Some(Self::JitWritable),
            "static-aot" | "static" | "no-jit" | "nojit" => Some(Self::StaticAotOnly),
            "interpreter" | "interp" => Some(Self::InterpreterOnly),
            _ => None,
        }
    }
}

/// Process-wide execution policy read from `PORT_EXEC_MODE` (default [`ExecMode::Auto`]).
pub fn exec_mode() -> ExecMode {
    static MODE: OnceLock<ExecMode> = OnceLock::new();
    *MODE.get_or_init(|| {
        std::env::var("PORT_EXEC_MODE")
            .ok()
            .and_then(|v| ExecMode::parse(&v))
            .unwrap_or(ExecMode::Auto)
    })
}

#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
const PROT_RW: i32 = 1 | 2;
const PROT_RWX: i32 = 1 | 2 | 4;
#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
const MAP_PRIVATE_ANON: i32 = 0x0002 | 0x1000;
const MAP_PRIVATE_ANON_JIT: i32 = 0x0002 | 0x1000 | 0x0800;

extern "C" {
    fn mmap(addr: *mut u8, len: usize, prot: i32, flags: i32, fd: i32, off: i64) -> *mut u8;
    fn munmap(addr: *mut u8, len: usize) -> i32;
    fn sys_icache_invalidate(start: *mut u8, len: usize);
}

#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
extern "C" {
    fn pthread_jit_write_protect_np(enabled: i32);
    fn madvise(addr: *mut u8, len: usize, advice: i32) -> i32;
}

/// Probe once whether this process can allocate writable+executable `MAP_JIT` pages.
pub fn probe_jit_writable() -> bool {
    #[cfg(not(target_arch = "aarch64"))]
    {
        false
    }
    #[cfg(target_arch = "aarch64")]
    {
        unsafe {
            let p = mmap(core::ptr::null_mut(), 16384, PROT_RWX, MAP_PRIVATE_ANON_JIT, -1, 0);
            if p.is_null() || p as isize == -1 {
                return false;
            }
            let _ = munmap(p, 16384);
            true
        }
    }
}

/// True when dynamic `MAP_JIT` code generation/patching is allowed and supported.
pub fn jit_writable() -> bool {
    static WRITABLE: OnceLock<bool> = OnceLock::new();
    *WRITABLE.get_or_init(|| {
        match exec_mode() {
            ExecMode::StaticAotOnly => {
                log::info!("exec_mem: PORT_EXEC_MODE=static-aot; MAP_JIT disabled");
                false
            }
            ExecMode::InterpreterOnly => {
                log::info!("exec_mem: PORT_EXEC_MODE=interpreter; MAP_JIT and static AOT disabled");
                false
            }
            ExecMode::Auto => {
                #[cfg(target_os = "ios")]
                {
                    log::info!(
                        "exec_mem: iOS target defaults to zero-MAP_JIT static-AOT + interpreter mode (set PORT_EXEC_MODE=jit to probe MAP_JIT)"
                    );
                    false
                }
                #[cfg(not(target_os = "ios"))]
                {
                    let ok = probe_jit_writable();
                    if !ok {
                        log::info!(
                            "exec_mem: MAP_JIT unavailable on this platform/entitlement; running static-AOT + interpreter mode"
                        );
                    }
                    ok
                }
            }
            ExecMode::JitWritable => {
                let ok = probe_jit_writable();
                if !ok {
                    log::info!(
                        "exec_mem: MAP_JIT unavailable on this platform/entitlement; running static-AOT + interpreter mode"
                    );
                }
                ok
            }
        }
    })
}

/// Allocate a `MAP_JIT` RWX region of `len` bytes, returning `None` cleanly when
/// `MAP_JIT` is disabled by policy or rejected by the kernel.
pub unsafe fn alloc_jit(len: usize) -> Option<*mut u8> {
    if !jit_writable() || len == 0 {
        return None;
    }
    let p = mmap(core::ptr::null_mut(), len, PROT_RWX, MAP_PRIVATE_ANON_JIT, -1, 0);
    if p.is_null() || p as isize == -1 {
        None
    } else {
        Some(p)
    }
}

/// Release a `MAP_JIT` region allocated by [`alloc_jit`].
pub unsafe fn free_jit(ptr: *mut u8, len: usize) {
    if !ptr.is_null() && len != 0 {
        munmap(ptr, len);
    }
}

/// Toggle per-thread Apple Silicon APRR JIT write protection (`false` = RW, `true` = RX).
/// On iOS, resolved lazily via `dlsym` so binaries never reference a missing SDK symbol.
#[inline(always)]
pub unsafe fn jit_write_protect(enabled: bool) {
    #[cfg(all(target_arch = "aarch64", target_os = "macos"))]
    {
        pthread_jit_write_protect_np(enabled as i32);
    }
    #[cfg(all(target_arch = "aarch64", target_os = "ios"))]
    {
        type WriteProtectFn = unsafe extern "C" fn(i32);
        static FN: OnceLock<Option<WriteProtectFn>> = OnceLock::new();
        let f = *FN.get_or_init(|| {
            let sym = win32_rt::libc::dlsym(
                win32_rt::libc::RTLD_DEFAULT,
                c"pthread_jit_write_protect_np".as_ptr(),
            );
            if sym.is_null() {
                None
            } else {
                Some(core::mem::transmute::<*mut core::ffi::c_void, WriteProtectFn>(sym))
            }
        });
        if let Some(f) = f {
            f(enabled as i32);
        }
    }
    #[cfg(not(all(target_arch = "aarch64", any(target_os = "macos", target_os = "ios"))))]
    {
        let _ = enabled;
    }
}

/// Flush instruction cache for `[start, start + len)`.
#[inline(always)]
pub unsafe fn icache_invalidate(start: *mut u8, len: usize) {
    if !start.is_null() && len > 0 {
        sys_icache_invalidate(start, len);
    }
}

// ---------------------------------------------------------------------------
// Static AOT Registry (signed, read-only __TEXT ARM64 modules — zero MAP_JIT)
// ---------------------------------------------------------------------------

/// Magic constant (`"SAOT"`) for [`StaticAotModuleDesc`].
pub const STATIC_AOT_DESC_MAGIC: u32 = 0x5341_4F54;
/// Version 6 adds `got_slots` / `got_entries` / `got_count` for read-only `adrp; ldr`
/// inline plain-call loads backed by writable `(__DATA, __saot_got)`.
pub const STATIC_AOT_DESC_VERSION: u32 = 6;

/// Module descriptor flags (`StaticAotModuleDesc::flags`).
pub const STATIC_AOT_MOD_HAS_RAS: u32 = 1 << 0;
pub const STATIC_AOT_MOD_HAS_XMM_PIN: u32 = 1 << 1;
pub const STATIC_AOT_MOD_HAS_AOT_PROBE: u32 = 1 << 2;
/// Entries imply their own route expectations. Additional (VA, host)
/// checks follow the entries in the same immutable section.
pub const STATIC_AOT_MOD_HAS_ROUTE_CHECKS: u32 = 1 << 3;
/// Immutable constant section appends bank and `ADRP` relocation tables so
/// macOS can clone `FEAT_LSE2`-trap static code into self-patching `MAP_JIT`.
pub const STATIC_AOT_MOD_HAS_LSE2_RELOCS: u32 = 1 << 4;
/// Sanity marker (`"LSE2"`) stored in the 4-word LSE2 relocation tail header.
pub const STATIC_AOT_LSE2_TAIL_MAGIC: u32 = 0x4C53_4532;

/// One block entry inside a statically linked, signed ARM64 AOT module.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StaticAotEntry {
    /// Guest RVA relative to the PE image base.
    pub rva: u32,
    /// Byte offset from the module's signed `__TEXT` code base.
    pub code_offset: u32,
    /// Bit 0 (`STATIC_AOT_FLAG_HOST_CALLABLE`): block IP is host-callable.
    pub flags: u32,
}
const _: () = assert!(core::mem::size_of::<StaticAotEntry>() == 12);

/// Entry flag indicating the block targets a host-callable function.
pub const STATIC_AOT_FLAG_HOST_CALLABLE: u32 = 1 << 0;

/// One runtime-resolved slot descriptor inside [`StaticAotModuleDesc::got_entries`].
/// `kind` matches `RELOC_HOST_FN` (0), `RELOC_SLOT_VAL` (1), `RELOC_QPC_STATE` (2),
/// or `RELOC_XINPUT_STATE` (3).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StaticAotGotEntry {
    pub kind: u8,
    pub bail: u8,
    pub _pad: [u8; 6],
    pub va: u64,
    pub src: u64,
}
const _: () = assert!(core::mem::size_of::<StaticAotGotEntry>() == 24);

/// Descriptor embedded in `__DATA_CONST,__const` of every static Mach-O `.o` emitted
/// by [`super::static_macho`]. Auto-registered before `main()` via `__DATA,__mod_init_func`
/// calling [`port_static_aot_register_desc`].
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct StaticAotModuleDesc {
    pub magic: u32,
    pub version: u32,
    pub knobs: u64,
    /// Windows PE base address the ARM64 blocks were compiled for (0 = base-agnostic).
    pub image_base: u64,
    pub image_size: u64,
    pub image_hash: [u64; 2],
    /// Runtime address of the module's signed `__TEXT` stub + block code blob.
    pub code_base: usize,
    pub code_len: u32,
    /// Byte offset of the `enter` stub from `code_base`.
    pub enter_off: u32,
    /// Byte offset of the `lookup_rip` stub from `code_base`.
    pub lookup_rip_off: u32,
    /// Bitmask of `STATIC_AOT_MOD_HAS_*`.
    pub flags: u32,
    pub entry_count: u32,
    /// Number of additional 12-byte checks when HAS_ROUTE_CHECKS is set.
    pub _pad: u32,
    pub entries: *const StaticAotEntry,
    pub module_name: *const c_char,
    /// Writable `(__DATA, __saot_got)` table populated on bind/recheck (`null` if `got_count == 0`).
    pub got_slots: *mut u64,
    /// Immutable `got_count` descriptors in `(__TEXT, __const)` matching `got_slots`.
    pub got_entries: *const StaticAotGotEntry,
    pub got_count: u32,
    pub _got_pad: u32,
}
const _: () = assert!(core::mem::size_of::<StaticAotModuleDesc>() == 120);

/// Backing storage for a static AOT module's sorted entry table.
/// Statically linked `__TEXT,__const` descriptors borrow directly with zero heap copy;
/// dynamic / unsorted registrations own a compact `Arc<[StaticAotEntry]>`.
#[derive(Clone, Debug)]
enum StaticEntries {
    Borrowed(&'static [StaticAotEntry]),
    Owned(Arc<[StaticAotEntry]>),
}

impl StaticEntries {
    #[inline]
    fn as_slice(&self) -> &[StaticAotEntry] {
        match self {
            StaticEntries::Borrowed(s) => s,
            StaticEntries::Owned(a) => a,
        }
    }

    #[inline]
    fn len(&self) -> usize {
        self.as_slice().len()
    }

    #[inline]
    fn is_empty(&self) -> bool {
        self.as_slice().is_empty()
    }
}

#[derive(Clone, Debug)]
struct RegisteredStaticModule {
    name_lower: String,
    compiled_image_base: u64,
    image_size: u64,
    // Hand-registered entry lists have no descriptor. Even an all-zero
    // hash on a signed descriptor still requires identity verification.
    image_hash: Option<[u64; 2]>,
    knobs: u64,
    code_base: usize,
    code_len: u32,
    enter_off: u32,
    lookup_rip_off: u32,
    flags: u32,
    entries: StaticEntries,
    #[cfg_attr(not(target_arch = "aarch64"), allow(dead_code))]
    extra_routes: Arc<[(u64, bool)]>,
    #[cfg_attr(not(target_arch = "aarch64"), allow(dead_code))]
    got_slots: usize,
    #[cfg_attr(not(target_arch = "aarch64"), allow(dead_code))]
    got_entries: &'static [StaticAotGotEntry],
    #[cfg_attr(not(all(target_arch = "aarch64", target_os = "macos")), allow(dead_code))]
    lse2_slab_bytes: u32,
    #[cfg_attr(not(all(target_arch = "aarch64", target_os = "macos")), allow(dead_code))]
    lse2_banks: &'static [u32],
    #[cfg_attr(not(all(target_arch = "aarch64", target_os = "macos")), allow(dead_code))]
    lse2_adrps: &'static [u32],
}

#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
#[derive(Debug)]
struct StaticJitClone {
    region: usize,
    len: usize,
    got_region: usize,
    got_len: usize,
    lse2_slots: Vec<usize>,
}

#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
impl Drop for StaticJitClone {
    fn drop(&mut self) {
        for &slot in &self.lse2_slots {
            super::jit::unregister_lse2_region(slot);
        }
        unsafe {
            free_jit(self.region as *mut u8, self.len);
            if self.got_region != 0 && self.got_len != 0 {
                let _ = munmap(self.got_region as *mut u8, self.got_len);
            }
        }
    }
}

#[derive(Clone, Debug)]
struct BoundStaticModule {
    name_lower: String,
    guest_base: u64,
    guest_end: u64,
    code_base: usize,
    #[cfg_attr(not(target_arch = "aarch64"), allow(dead_code))]
    code_len: u32,
    enter_addr: usize,
    lookup_rip_addr: usize,
    has_ras: bool,
    entries: StaticEntries,
    /// Lazily sorted `(code_offset, rva)` index populated only when a sampler resolves static PCs.
    #[cfg(target_arch = "aarch64")]
    entries_by_off: std::sync::OnceLock<Box<[(u32, u32)]>>,
    #[cfg(target_arch = "aarch64")]
    routes: Option<super::aot::StaticRouteChecks>,
    #[cfg(target_arch = "aarch64")]
    got_slots: usize,
    #[cfg(target_arch = "aarch64")]
    got_entries: &'static [StaticAotGotEntry],
    #[cfg(all(target_arch = "aarch64", target_os = "macos"))]
    jit_clone: Option<Arc<StaticJitClone>>,
}

/// Immutable snapshot published on every static AOT bind/unbind.
struct StaticAotSnapshot {
    /// Bounding guest span `[min_guest, max_guest)` across all bound modules for O(1) reject.
    min_guest: u64,
    max_guest: u64,
    /// Sorted, merged half-open guest ranges `[start, end)` across all bound modules.
    ranges: Box<[(u64, u64)]>,
    /// Open-addressed probe table (`[shift, mask, (ip, code) * cap]`), shared with `STATIC_PROBE`.
    probe_base: usize,
    /// Compact sorted `(guest_ip, host_code_addr)` table for `STATIC_AOT_FLAG_HOST_CALLABLE`
    /// blocks (checked only on probe miss).
    host_entries: Box<[(u64, usize)]>,
}

/// Owned heap backing for the active published static AOT tables.
///
/// While [`STATIC_READERS_ACTIVE`] is `false` (during sequential initial PE boot before
/// any guest thread executes), replacing this drops the previous probe table and snapshot
/// instead of leaking hundreds of MiB of intermediate hash tables. Once any reader has
/// observed a published table, superseded allocations are retired in `RETIRED_STATIC` so
/// lock-free readers remain sound for process lifetime.
struct PublishedStatic {
    _probe: Option<Box<[u64]>>,
    _snap: Option<Box<StaticAotSnapshot>>,
}
unsafe impl Send for PublishedStatic {}

static STATIC_REGISTERED: RwLock<Vec<RegisteredStaticModule>> = RwLock::new(Vec::new());
struct StaticBindings {
    modules: Vec<BoundStaticModule>,
    initial_loader: Option<std::thread::ThreadId>,
}

impl StaticBindings {
    fn changed(&mut self) {
        if self.initial_loader.is_some_and(|id| id == std::thread::current().id()) {
            return;
        }
        // A concurrent loader ends the batch. Publish the verified modules
        // now so a late LoadLibrary never depends on the boot thread returning.
        self.initial_loader = None;
        publish_static_aot_locked(&self.modules);
    }
}

static STATIC_BOUND: RwLock<StaticBindings> = RwLock::new(StaticBindings {
    modules: Vec::new(),
    initial_loader: None,
});
static STATIC_PUBLISHED: Mutex<Option<PublishedStatic>> = Mutex::new(None);
static RETIRED_STATIC: Mutex<Vec<PublishedStatic>> = Mutex::new(Vec::new());
#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
static RETIRED_STATIC_JIT: Mutex<Vec<Arc<StaticJitClone>>> = Mutex::new(Vec::new());
/// Flipped to `true` the first time any thread reads `STATIC_PROBE`, `STATIC_SNAP`, or
/// `STATIC_ENTER` (starts lock-free retirement instead of freeing superseded boot tables).
static STATIC_READERS_ACTIVE: AtomicBool = AtomicBool::new(false);
/// Fast lock-free counter of bound static AOT blocks (0 => zero overhead on lookup).
static STATIC_BOUND_BLOCKS: AtomicUsize = AtomicUsize::new(0);
/// Published heap probe table (`[shift, mask, (ip, fast) * (mask + 1)]`) for bound static
/// AOT blocks, matching the exact layout read by `aot_probe` in signed `__TEXT` stubs.
static STATIC_PROBE: AtomicUsize = AtomicUsize::new(0);
/// Immutable leaked snapshot for lock-free O(1) [`lookup_static_aot`].
static STATIC_SNAP: AtomicPtr<StaticAotSnapshot> = AtomicPtr::new(core::ptr::null_mut());
/// Monotonic generation bumped (skipping 0) on every static AOT bind/unbind.
static STATIC_AOT_GEN: AtomicU32 = AtomicU32::new(1);
/// Zero for no signed modules, usize::MAX for new bindings, or a checked
/// 32-bit dispatcher generation. The normal execution path never takes a lock.
#[cfg(target_arch = "aarch64")]
static STATIC_ROUTES_GEN: AtomicUsize = AtomicUsize::new(0);
/// Active signed `__TEXT` entry stub `(enter, lookup_rip, has_ras)` for zero-`MAP_JIT` runs.
static STATIC_ENTER: AtomicUsize = AtomicUsize::new(0);
static STATIC_LOOKUP_RIP: AtomicUsize = AtomicUsize::new(0);
static STATIC_HAS_RAS: AtomicBool = AtomicBool::new(false);

#[cfg(target_arch = "aarch64")]
const STATIC_JMUL: u64 = super::jit::JMUL;
#[cfg(not(target_arch = "aarch64"))]
const STATIC_JMUL: u64 = 0x9E37_79B9_7F4A_7C15;

#[cfg(test)]
std::thread_local! {
    /// Test-only counter of [`lookup_static_aot`] invocations on this thread (verifies
    /// negative caching eliminates repeated registry lookups).
    static TEST_STATIC_LOOKUPS: core::cell::Cell<u64> = const { core::cell::Cell::new(0) };
}

/// Number of [`lookup_static_aot`] calls made on this thread (tests).
#[cfg(test)]
pub(crate) fn test_static_lookups() -> u64 {
    TEST_STATIC_LOOKUPS.with(|c| c.get())
}

/// Reset the per-thread [`lookup_static_aot`] call counter (tests).
#[cfg(test)]
pub(crate) fn test_reset_static_lookups() {
    TEST_STATIC_LOOKUPS.with(|c| c.set(0));
}

/// Monotonic generation counter for bound static AOT modules (never 0).
/// Bumped whenever static AOT modules are bound or unbound.
#[inline(always)]
pub fn static_aot_gen() -> u32 {
    let g = STATIC_AOT_GEN.load(Ordering::Acquire);
    if g == 0 { 1 } else { g }
}

/// Advance `STATIC_AOT_GEN` skipping `0`. Caller must hold `STATIC_BOUND.write()`.
fn bump_static_aot_gen_locked() {
    let cur = STATIC_AOT_GEN.load(Ordering::Relaxed);
    let next = match cur.wrapping_add(1) {
        0 => 1,
        n => n,
    };
    STATIC_AOT_GEN.store(next, Ordering::Release);
}

fn norm_module_name(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
    base.to_ascii_lowercase()
}

/// C-ABI registration entrypoint invoked automatically by `__DATA,__mod_init_func`
/// constructors inside static Mach-O `.o` AOT modules (or explicitly from Swift/C).
#[no_mangle]
pub unsafe extern "C" fn port_static_aot_register_desc(desc: *const StaticAotModuleDesc) {
    if desc.is_null() {
        return;
    }
    let _ = register_static_aot_desc(&*desc);
}

/// Register a signed static AOT module from its embedded [`StaticAotModuleDesc`].
/// Returns `true` if accepted.
///
/// # Safety
/// All pointers must describe immutable, process-lifetime storage. For a
/// descriptor with HAS_ROUTE_CHECKS, the entries and the extra records are
/// contiguous and immediately precede the NUL-terminated module name.
pub unsafe fn register_static_aot_desc(desc: &StaticAotModuleDesc) -> bool {
    if desc.magic != STATIC_AOT_DESC_MAGIC || desc.version != STATIC_AOT_DESC_VERSION {
        log::warn!(
            "exec_mem: ignoring static AOT descriptor with bad magic/version ({:#x}/v{})",
            desc.magic,
            desc.version
        );
        return false;
    }
    if !super::features::host().can_run(desc.knobs) {
        log::warn!("exec_mem: ignoring static AOT image requiring unavailable ARM features");
        return false;
    }
    if desc.code_base == 0 || desc.entries.is_null() || desc.entry_count == 0 || desc.module_name.is_null() {
        return false;
    }
    let Ok(name) = CStr::from_ptr(desc.module_name).to_str() else {
        return false;
    };
    let checked = desc.flags & STATIC_AOT_MOD_HAS_ROUTE_CHECKS != 0;
    let count = desc.entry_count as usize;
    let records = if checked { desc._pad as usize } else { 0 };
    if checked && (desc.entries as usize).checked_add((count + records) * 12) != Some(desc.module_name as usize) {
        log::warn!("exec_mem: ignoring malformed static AOT dispatch table for {name}");
        return false;
    }
    let rows: &'static [StaticAotEntry] = core::slice::from_raw_parts(desc.entries, count + records);
    let (slice, tail) = rows.split_at(count);
    let mut extra_routes = Vec::with_capacity(records);
    for row in tail {
        let va = u64::from(row.rva) | (u64::from(row.code_offset) << 32);
        if row.flags > 1 || extra_routes.last().is_some_and(|&(prev, _)| prev >= va) {
            return false;
        }
        extra_routes.push((va, row.flags != 0));
    }
    if checked && slice.iter().any(|e| {
        u64::from(e.rva) >= desc.image_size || e.code_offset >= desc.code_len
            || e.code_offset & 3 != 0 || e.flags & !STATIC_AOT_FLAG_HOST_CALLABLE != 0
    }) {
        return false;
    }
    let entries = if slice.windows(2).all(|w| w[0].rva < w[1].rva) {
        StaticEntries::Borrowed(slice)
    } else if checked {
        return false;
    } else {
        let mut sorted = slice.to_vec();
        sorted.sort_unstable_by_key(|e| e.rva);
        sorted.dedup_by_key(|e| e.rva);
        StaticEntries::Owned(Arc::from(sorted))
    };
    let got_count = desc.got_count as usize;
    if got_count > (1 << 20)
        || (got_count != 0 && (desc.got_slots.is_null() || desc.got_entries.is_null() || (desc.got_slots as usize) & 7 != 0))
    {
        return false;
    }
    let got_entries: &'static [StaticAotGotEntry] = if got_count == 0 {
        &[]
    } else {
        core::slice::from_raw_parts(desc.got_entries, got_count)
    };
    if got_entries.iter().any(|g| g.kind > 3 || g.bail > 1 || (g.kind == 1 && g.src == 0)) {
        return false;
    }
    let (lse2_slab_bytes, lse2_banks, lse2_adrps): (u32, &'static [u32], &'static [u32]) =
        if desc.flags & STATIC_AOT_MOD_HAS_LSE2_RELOCS != 0 {
            if !checked || (desc.entries as usize) & 7 != 0 {
                return false;
            }
            let name_off = (desc.module_name as usize).wrapping_sub(desc.entries as usize);
            let after_name = (name_off + name.len() + 1 + 7) & !7;
            let expected_tail = after_name + got_count * core::mem::size_of::<StaticAotGotEntry>();
            if desc._got_pad as usize != expected_tail
                || (got_count != 0
                    && (desc.got_entries as usize) != (desc.entries as usize).wrapping_add(after_name))
            {
                return false;
            }
            let hdr = core::slice::from_raw_parts(
                (desc.entries as *const u8).add(expected_tail) as *const u32,
                4,
            );
            let bank_count = hdr[0] as usize;
            let adrp_count = hdr[1] as usize;
            let slab_bytes = hdr[2];
            if hdr[3] != STATIC_AOT_LSE2_TAIL_MAGIC
                || bank_count == 0
                || bank_count > 64
                || adrp_count > (1 << 22)
                || slab_bytes % 16 != 0
            {
                return false;
            }
            let banks = core::slice::from_raw_parts(hdr.as_ptr().add(4), bank_count);
            let adrps = core::slice::from_raw_parts(hdr.as_ptr().add(4 + bank_count), adrp_count);
            (slab_bytes, banks, adrps)
        } else {
            (0, &[], &[])
        };
    register_static_aot_internal(
        name,
        desc.image_base,
        desc.image_size,
        Some(desc.image_hash),
        desc.knobs,
        desc.code_base,
        desc.code_len,
        desc.enter_off,
        desc.lookup_rip_off,
        desc.flags,
        entries,
        extra_routes.into(),
        if got_count == 0 { 0 } else { desc.got_slots as usize },
        got_entries,
        lse2_slab_bytes,
        lse2_banks,
        lse2_adrps,
    );
    true
}

/// Register a statically linked, Apple-signed ARM64 AOT module for PE image `name`
/// (e.g. `"Game.exe"` or `"foo.dll"`). `code_base` points into read-only executable
/// `__TEXT` memory emitted by the offline static Mach-O `.o` compiler.
///
/// Safe to call before PE loading (e.g. from C/Swift startup or `__attribute__((constructor))`).
pub fn register_static_aot_module(name: &str, code_base: usize, entries: &[StaticAotEntry]) {
    if code_base == 0 || entries.is_empty() {
        return;
    }
    let mut sorted = entries.to_vec();
    sorted.sort_unstable_by_key(|e| e.rva);
    sorted.dedup_by_key(|e| e.rva);
    register_static_aot_internal(
        name,
        0,
        0,
        None,
        0,
        code_base,
        0,
        0,
        0,
        0,
        StaticEntries::Owned(Arc::from(sorted)),
        Arc::from([]),
        0,
        &[],
        0,
        &[],
        &[],
    );
}

#[allow(clippy::too_many_arguments)]
fn register_static_aot_internal(
    name: &str,
    compiled_image_base: u64,
    image_size: u64,
    image_hash: Option<[u64; 2]>,
    knobs: u64,
    code_base: usize,
    code_len: u32,
    enter_off: u32,
    lookup_rip_off: u32,
    flags: u32,
    entries: StaticEntries,
    extra_routes: Arc<[(u64, bool)]>,
    got_slots: usize,
    got_entries: &'static [StaticAotGotEntry],
    lse2_slab_bytes: u32,
    lse2_banks: &'static [u32],
    lse2_adrps: &'static [u32],
) {
    let name_lower = norm_module_name(name);
    let count = entries.len();

    let mut reg = STATIC_REGISTERED.write().unwrap_or_else(|e| e.into_inner());
    reg.retain(|m| m.name_lower != name_lower);
    reg.push(RegisteredStaticModule {
        name_lower: name_lower.clone(),
        compiled_image_base,
        image_size,
        image_hash,
        knobs,
        code_base,
        code_len,
        enter_off,
        lookup_rip_off,
        flags,
        entries,
        extra_routes,
        got_slots,
        got_entries,
        lse2_slab_bytes,
        lse2_banks,
        lse2_adrps,
    });
    log::info!(
        "exec_mem: registered static AOT module {name_lower} ({count} blocks, code_base={code_base:#x}, compiled_base={compiled_image_base:#x})"
    );
}

/// If a static AOT module is registered for PE image `name` with a fixed compiled image
/// base, return that base so the PE loader can prefer mapping the PE at the exact address.
pub fn static_aot_preferred_base(name: &str) -> Option<usize> {
    let name_lower = norm_module_name(name);
    let reg = STATIC_REGISTERED.read().unwrap_or_else(|e| e.into_inner());
    reg.iter()
        .find(|m| m.name_lower == name_lower && m.compiled_image_base != 0)
        .map(|m| m.compiled_image_base as usize)
}

/// Exact address hints for the other images linked alongside this executable.
/// Reserving an address grants no execution rights. The loader still checks the
/// mapped PE's base, size and content hash before publishing any entry points.
pub fn static_aot_dependency_windows(executable: &str) -> Vec<(String, usize, usize)> {
    let reg = STATIC_REGISTERED.read().unwrap_or_else(|e| e.into_inner());
    if reg.is_empty() {
        return Vec::new();
    }
    let exe = norm_module_name(executable);
    let eligible = |m: &RegisteredStaticModule| {
        m.image_hash.is_some_and(|h| h != [0, 0])
            && m.compiled_image_base >= 1 << 32
            && m.image_size != 0
            && m.image_size <= (1 << 32)
            && m.compiled_image_base.checked_add(m.image_size).is_some_and(|end| end <= 1 << 47)
    };
    if !reg.iter().any(|m| m.name_lower == exe && eligible(m)) || exec_mode() == ExecMode::InterpreterOnly {
        return Vec::new();
    }
    reg.iter()
        .filter(|m| m.name_lower != exe && eligible(m))
        .map(|m| (m.name_lower.clone(), m.compiled_image_base as usize, m.image_size as usize))
        .collect()
}

/// Publish the first EXE and its import tree in one pass. No guest code
/// should run inside `load`. Until the batch is published, lookups miss
/// and the generation is unchanged. Later loads always publish eagerly.
pub fn with_initial_static_aot<T, E>(load: impl FnOnce() -> Result<T, E>) -> Result<T, E> {
    struct InitialLoad {
        owner: std::thread::ThreadId,
        complete: bool,
    }
    impl Drop for InitialLoad {
        fn drop(&mut self) {
            let mut state = STATIC_BOUND.write().unwrap_or_else(|e| e.into_inner());
            if state.initial_loader != Some(self.owner) {
                return;
            }
            state.initial_loader = None;
            if !self.complete {
                state.modules.clear();
            } else if !state.modules.is_empty() {
                publish_static_aot_locked(&state.modules);
            }
        }
    }

    if STATIC_REGISTERED.read().unwrap_or_else(|e| e.into_inner()).len() < 2 {
        return load();
    }
    let mut guard = {
        let mut state = STATIC_BOUND.write().unwrap_or_else(|e| e.into_inner());
        if state.initial_loader.is_some() || !state.modules.is_empty() {
            drop(state);
            return load();
        }
        let owner = std::thread::current().id();
        state.initial_loader = Some(owner);
        InitialLoad { owner, complete: false }
    };
    let result = load();
    guard.complete = result.is_ok();
    result
}

/// Build an open-addressed probe table (`[shift, mask, (ip, code) * cap]`) directly
/// from `list` in two passes (zero intermediate `live` Vec allocation), matching the
/// exact layout read by `aot_probe` in signed `__TEXT` stubs.
fn build_static_probe_from_modules(
    list: &[BoundStaticModule],
) -> (Option<Box<[u64]>>, Vec<(u64, usize)>) {
    let mut live_count = 0usize;
    let mut host_count = 0usize;
    for m in list {
        let span = m.guest_end.saturating_sub(m.guest_base);
        for e in m.entries.as_slice() {
            if (e.rva as u64) >= span {
                continue;
            }
            if m.guest_base.wrapping_add(e.rva as u64) == 0 {
                continue;
            }
            if (e.flags & STATIC_AOT_FLAG_HOST_CALLABLE) != 0 {
                host_count += 1;
            } else {
                live_count += 1;
            }
        }
    }
    let mut host_entries: Vec<(u64, usize)> = Vec::with_capacity(host_count);
    let mut probe_box = if live_count == 0 {
        None
    } else {
        // On iOS (strict 6 GiB Jetsam ceiling), a ~73% max load factor (`live * 4 / 3`)
        // halves the static probe table from 128 MiB -> 64 MiB for 3M+ blocks while
        // keeping average linear-probe length ~2.4 slots.
        let target = if cfg!(target_os = "ios") {
            live_count.saturating_mul(4) / 3 + 1
        } else {
            live_count.saturating_mul(2)
        };
        let bits = target.max(2).next_power_of_two().trailing_zeros().max(10);
        let cap = 1usize << bits;
        let shift = 64 - bits as u64;
        let mask = cap as u64 - 1;
        let mut buf = vec![0u64; 2 + 2 * cap].into_boxed_slice();
        buf[0] = shift;
        buf[1] = mask;
        Some((buf, shift, cap - 1))
    };

    for m in list {
        let span = m.guest_end.saturating_sub(m.guest_base);
        for e in m.entries.as_slice() {
            if (e.rva as u64) >= span {
                continue;
            }
            let ip = m.guest_base.wrapping_add(e.rva as u64);
            if ip == 0 {
                continue;
            }
            let code = m.code_base.wrapping_add(e.code_offset as usize);
            if (e.flags & STATIC_AOT_FLAG_HOST_CALLABLE) != 0 {
                host_entries.push((ip, code));
            } else if let Some((ref mut buf, shift, mask_usize)) = probe_box {
                let mut i = (ip.wrapping_mul(STATIC_JMUL) >> shift) as usize & mask_usize;
                loop {
                    let slot = 2 + 2 * i;
                    let k = buf[slot];
                    if k == 0 || k == ip {
                        buf[slot + 1] = code as u64;
                        buf[slot] = ip;
                        break;
                    }
                    i = (i + 1) & mask_usize;
                }
            }
        }
    }
    host_entries.sort_unstable_by_key(|&(ip, _)| ip);
    host_entries.dedup_by_key(|e| e.0);
    (probe_box.map(|(b, _, _)| b), host_entries)
}

/// Publish a fresh [`StaticAotSnapshot`], `STATIC_PROBE`, entry stub atomics, block count,
/// and bump [`STATIC_AOT_GEN`] (last, with Release ordering). Caller holds `STATIC_BOUND.write()`.
fn publish_static_aot_locked(list: &[BoundStaticModule]) {
    let mut raw_ranges: Vec<(u64, u64)> = list
        .iter()
        .filter(|m| m.guest_end > m.guest_base && !m.entries.is_empty())
        .map(|m| (m.guest_base, m.guest_end))
        .collect();
    raw_ranges.sort_unstable();
    let mut ranges: Vec<(u64, u64)> = Vec::with_capacity(raw_ranges.len());
    for (s, e) in raw_ranges {
        if let Some(last) = ranges.last_mut() {
            if s <= last.1 {
                last.1 = last.1.max(e);
                continue;
            }
        }
        ranges.push((s, e));
    }

    let (probe_box, host_entries) = build_static_probe_from_modules(list);
    let probe_base = probe_box.as_ref().map_or(0, |b| b.as_ptr() as usize);
    let snap_box = if ranges.is_empty() {
        None
    } else {
        let min_guest = ranges[0].0;
        let max_guest = ranges[ranges.len() - 1].1;
        Some(Box::new(StaticAotSnapshot {
            min_guest,
            max_guest,
            ranges: ranges.into_boxed_slice(),
            probe_base,
            host_entries: host_entries.into_boxed_slice(),
        }))
    };
    let snap_ptr = snap_box
        .as_ref()
        .map_or(core::ptr::null_mut(), |b| (&**b as *const StaticAotSnapshot) as *mut StaticAotSnapshot);

    STATIC_PROBE.store(probe_base, Ordering::Release);
    STATIC_SNAP.store(snap_ptr, Ordering::Release);
    // Pair with the SeqCst fence in `mark_static_readers_active` so a concurrent first
    // reader either sees the new pointers or forces us to observe `STATIC_READERS_ACTIVE == true`.
    core::sync::atomic::fence(Ordering::SeqCst);

    let prev = STATIC_PUBLISHED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .replace(PublishedStatic { _probe: probe_box, _snap: snap_box });
    if let Some(old) = prev {
        if STATIC_READERS_ACTIVE.load(Ordering::Acquire) {
            // Concurrent lock-free readers may still reference the previous snapshot/probe.
            RETIRED_STATIC.lock().unwrap_or_else(|e| e.into_inner()).push(old);
        } else {
            // Sequential boot before any guest thread started: drop old tables cleanly
            // instead of leaking ~320 MiB of intermediate probe tables.
            drop(old);
        }
    }

    let enter_info = list
        .iter()
        .find(|b| b.enter_addr != 0 && b.lookup_rip_addr != 0)
        .map(|b| (b.enter_addr, b.lookup_rip_addr, b.has_ras));
    match enter_info {
        Some((e, lr, ras)) => {
            STATIC_HAS_RAS.store(ras, Ordering::Release);
            STATIC_LOOKUP_RIP.store(lr, Ordering::Release);
            STATIC_ENTER.store(e, Ordering::Release);
        }
        None => {
            STATIC_ENTER.store(0, Ordering::Release);
            STATIC_LOOKUP_RIP.store(0, Ordering::Release);
            STATIC_HAS_RAS.store(false, Ordering::Release);
        }
    }

    let total: usize = list.iter().map(|b| b.entries.len()).sum();
    STATIC_BOUND_BLOCKS.store(total, Ordering::Release);
    #[cfg(target_arch = "aarch64")]
    STATIC_ROUTES_GEN.store(
        if list.iter().any(|m| m.routes.is_some() || !m.got_entries.is_empty()) {
            usize::MAX
        } else {
            0
        },
        Ordering::Release,
    );
    // Generation bump MUST be published last so Acquire readers see the complete snapshot.
    bump_static_aot_gen_locked();
}

/// Check signed direct links after hook installation, including on a
/// load-only run. The JIT entry path repeats this on later route changes.
#[cfg(target_arch = "aarch64")]
pub fn validate_static_aot_routes() {
    let _ = static_routes_current(crate::exe::va_gen());
}

#[cfg(target_arch = "aarch64")]
#[inline(always)]
pub(super) fn static_routes_current(vg: u32) -> bool {
    let seen = STATIC_ROUTES_GEN.load(Ordering::Acquire);
    seen == 0 || seen == vg as usize || recheck_static_routes(vg)
}

#[cfg(target_arch = "aarch64")]
fn static_got_src_ok(src: u64, guest_base: u64, guest_end: u64) -> bool {
    if src & 7 != 0 || !(0x1_0000..1u64 << 47).contains(&src) {
        return false;
    }
    #[cfg(test)]
    {
        let _ = (guest_base, guest_end);
        true
    }
    #[cfg(not(test))]
    {
        if src < 0x1_0000_0000 {
            return false;
        }
        let in_self = src >= guest_base && src.checked_add(8).is_some_and(|e| e <= guest_end);
        let eb = crate::exe::base() as u64;
        let in_exe = src >= eb && src.checked_add(8).is_some_and(|e| e <= eb.wrapping_add(crate::exe::image_size()));
        in_self || in_exe || crate::dll_native::in_mapped_image(src)
    }
}

/// Populate a bound static AOT module's writable `(__DATA, __saot_got)` pointer table.
/// Disables all guarded `RELOC_SLOT_VAL` entries first (`u64::MAX`), writes target
/// pointers with `Release` ordering, then enables each guarded `RELOC_SLOT_VAL` whose
/// live IAT entry matches the expected inline-host `bail` contract.
/// Returns `Err(va)` if an unguarded direct `RELOC_HOST_FN` (`src == 0`) cannot resolve.
#[cfg(target_arch = "aarch64")]
fn populate_static_got(
    guest_base: u64,
    guest_end: u64,
    got_slots: usize,
    got_entries: &[StaticAotGotEntry],
) -> Result<(), u64> {
    use core::sync::atomic::AtomicU64;
    use super::jit::{inline_host_fn, RELOC_HOST_FN, RELOC_QPC_STATE, RELOC_SLOT_VAL, RELOC_XINPUT_STATE};
    if got_entries.is_empty() {
        return Ok(());
    }
    let slots = unsafe { core::slice::from_raw_parts(got_slots as *const AtomicU64, got_entries.len()) };
    // Pass 1: disable guarded IAT comparisons before updating any HOST_FN pointer.
    for (slot, e) in slots.iter().zip(got_entries) {
        if e.kind == RELOC_SLOT_VAL {
            slot.store(u64::MAX, Ordering::Release);
        }
    }
    // Pass 2: populate direct/indirect host function pointers and fast-state pointers.
    for (slot, e) in slots.iter().zip(got_entries) {
        match e.kind {
            RELOC_QPC_STATE => {
                slot.store(win32_rt::kernel32::time::qpc_fast_state_ptr() as u64, Ordering::Release);
            }
            RELOC_XINPUT_STATE => {
                slot.store(win32_rt::misc::xinput1_4::xinput_fast_table_ptr() as u64, Ordering::Release);
            }
            RELOC_HOST_FN if e.src != 0 => {
                let resolved = if static_got_src_ok(e.src, guest_base, guest_end) {
                    let cur = unsafe { core::ptr::read_volatile(e.src as *const u64) };
                    inline_host_fn(cur)
                        .filter(|&(_, b)| b == (e.bail != 0))
                        .map_or(0, |(h, _)| h as u64)
                } else {
                    0
                };
                slot.store(resolved, Ordering::Release);
            }
            RELOC_HOST_FN => {
                let Some((h, b)) = inline_host_fn(e.va) else {
                    return Err(e.va);
                };
                if b != (e.bail != 0) {
                    return Err(e.va);
                }
                slot.store(h as u64, Ordering::Release);
            }
            _ => {}
        }
    }
    // Pass 3: publish matching live IAT values so inline guards succeed only when HOST_FN is valid.
    for (slot, e) in slots.iter().zip(got_entries) {
        if e.kind == RELOC_SLOT_VAL && static_got_src_ok(e.src, guest_base, guest_end) {
            let cur = unsafe { core::ptr::read_volatile(e.src as *const u64) };
            if inline_host_fn(cur).is_some_and(|(_, b)| b == (e.bail != 0)) {
                slot.store(cur, Ordering::Release);
            }
        }
    }
    Ok(())
}

#[cfg(target_arch = "aarch64")]
#[cold]
#[inline(never)]
fn recheck_static_routes(vg: u32) -> bool {
    let mut state = STATIC_BOUND.write().unwrap_or_else(|e| e.into_inner());
    if crate::exe::va_gen() != vg {
        return false;
    }
    let seen = STATIC_ROUTES_GEN.load(Ordering::Acquire);
    if seen == 0 || seen == vg as usize {
        return true;
    }
    let before = state.modules.len();
    state.modules.retain_mut(|m| {
        if let Some(routes) = &mut m.routes {
            let size = (m.guest_end - m.guest_base) as usize;
            if let Err(ip) = routes.validate(m.guest_base as usize, size, m.entries.as_slice()) {
                log::warn!(
                    "exec_mem: dispatch mismatch at {ip:#x} in {}, skipping static AOT for this module",
                    m.name_lower
                );
                return false;
            }
        }
        if let Err(va) = populate_static_got(m.guest_base, m.guest_end, m.got_slots, m.got_entries) {
            log::warn!(
                "exec_mem: direct GOT plain-call mismatch at {va:#x} in {}, skipping static AOT for this module",
                m.name_lower
            );
            return false;
        }
        true
    });
    let changed = state.modules.len() != before;
    if changed {
        // Never mutate the signed branches. Publish a replacement probe and
        // invalidate every per-thread cache before re-entering the guest.
        state.changed();
    }
    if crate::exe::va_gen() != vg {
        return false;
    }
    if state.modules.iter().any(|m| m.routes.is_some() || !m.got_entries.is_empty()) {
        STATIC_ROUTES_GEN.store(vg as usize, Ordering::Release);
    }
    !changed
}

/// Bind a manually registered entry list. This address-only API cannot
/// establish the identity of a PE. Signed descriptors bind through the
/// loader's mapped-image check, which can safely read executable sections.
pub fn bind_static_aot_module(name: &str, guest_base: usize, guest_size: usize) -> usize {
    try_bind_static_aot(name, guest_base, guest_size, None)
}

/// A remap can replace an earlier image at the same address. Retire its
/// published entries even when the replacement has no usable static object.
#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
fn retain_or_retire_static_jit(b: &BoundStaticModule) {
    if STATIC_READERS_ACTIVE.load(Ordering::Acquire) {
        if let Some(clone) = &b.jit_clone {
            RETIRED_STATIC_JIT
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(Arc::clone(clone));
        }
    }
}

/// True if any registered static AOT module carries `STATIC_AOT_MOD_HAS_LSE2_RELOCS`
/// so macOS should keep `MAP_JIT` enabled when `PORT_EXEC_MODE=auto` and clone it
/// with per-bank LSE2 patch slabs instead of falling back to repeated `SIGBUS` traps.
pub fn has_registered_static_lse2() -> bool {
    #[cfg(all(target_arch = "aarch64", target_os = "macos"))]
    {
        STATIC_REGISTERED
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .any(|m| (m.flags & STATIC_AOT_MOD_HAS_LSE2_RELOCS) != 0 && ((m.knobs >> 33) & 1) != 0)
    }
    #[cfg(not(all(target_arch = "aarch64", target_os = "macos")))]
    {
        false
    }
}

#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
unsafe fn alloc_rw_near(region_lo: usize, region_hi: usize, len: usize) -> Option<*mut u8> {
    if len == 0 {
        return None;
    }
    const MAX_DIST: usize = 0xF800_0000;
    let ok = |p: *mut u8| -> bool {
        if p.is_null() || p as isize == -1 {
            return false;
        }
        let lo = p as usize;
        let hi = lo.saturating_add(len);
        lo.abs_diff(region_lo) <= MAX_DIST
            && hi.abs_diff(region_lo) <= MAX_DIST
            && lo.abs_diff(region_hi) <= MAX_DIST
            && hi.abs_diff(region_hi) <= MAX_DIST
    };
    let mut hints = Vec::with_capacity(64);
    hints.push((region_hi + 0x3FFF) & !0x3FFF);
    if let Some(below) = region_lo.checked_sub((len + 0x3FFF) & !0x3FFF) {
        if below >= 0x1_0000_0000 {
            hints.push(below & !0x3FFF);
        }
    }
    for step in 1..=30usize {
        let delta = step << 26; // 64 MiB steps up to ~1.9 GiB
        hints.push(region_hi.saturating_add(delta) & !0x3FFF);
        if let Some(below) = region_lo.checked_sub(delta) {
            if below >= 0x1_0000_0000 {
                hints.push(below & !0x3FFF);
            }
        }
    }
    for hint in hints {
        let p = mmap(hint as *mut u8, len, PROT_RW, MAP_PRIVATE_ANON, -1, 0);
        if ok(p) {
            return Some(p);
        }
        if !p.is_null() && p as isize != -1 {
            let _ = munmap(p, len);
        }
    }
    None
}

#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
#[inline]
fn sign_extend_21(v: u32) -> i64 {
    ((v as i32) << 11 >> 11) as i64
}

#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
#[inline]
fn encode_adrp(rd: u32, delta_pages: i64) -> Option<u32> {
    if !(-(1i64 << 20)..(1i64 << 20)).contains(&delta_pages) {
        return None;
    }
    let imm = delta_pages as u32;
    Some(0x9000_0000 | ((imm & 3) << 29) | (((imm >> 2) & 0x7_FFFF) << 5) | (rd & 31))
}

/// Rewrite one relocated `ADRP` site copied from `old_pc` to `new_pc`:
/// - `__saot_got` `adrp + ldr` pairs are redirected to the sibling RW copy `new_got_base`
///   (preserving the low 12-bit page offset so `ldr` stays untouched).
/// - Per-bank 4-word `host_xfer` GOT veneers (`adrp; ldr/add; br x16; nop` or
///   `ld64`-relaxed `nop; adr; br x16; nop`) are rewritten to a 64-bit literal veneer
///   (`ldr x16, .+8; br x16; .quad fn_ptr`) so the `MAP_JIT` clone works at any 64-bit VA
///   regardless of ASLR distance from the main Mach-O image.
#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
unsafe fn relocate_static_site(
    dst: *mut u32,
    can_4words: bool,
    old_pc: usize,
    new_pc: usize,
    old_got_lo: usize,
    old_got_hi: usize,
    new_got_base: usize,
) -> bool {
    const BR_X16: u32 = 0xD61F_0200;
    const NOP: u32 = 0xD503_201F;
    let w0 = *dst;
    let w1 = *dst.add(1);
    let write_veneer = |fn_ptr: u64| {
        *dst = 0x5800_0050; // ldr x16, .+8
        *dst.add(1) = BR_X16;
        *dst.add(2) = fn_ptr as u32;
        *dst.add(3) = (fn_ptr >> 32) as u32;
    };
    if (w0 & 0x9F00_0000) == 0x9000_0000 {
        let imm21 = sign_extend_21((((w0 >> 5) & 0x7_FFFF) << 2) | ((w0 >> 29) & 3));
        let target_page = ((old_pc & !0xFFF) as i64).wrapping_add(imm21 << 12) as usize;
        if (w1 & 0xFFC0_0000) == 0xF940_0000 {
            let off12 = (((w1 >> 10) & 0xFFF) as usize) * 8;
            let target = target_page.wrapping_add(off12);
            if old_got_lo != 0 && target >= old_got_lo && target < old_got_hi {
                let new_target = new_got_base.wrapping_add(target - old_got_lo);
                let delta_pages =
                    ((new_target & !0xFFF) as i64).wrapping_sub((new_pc & !0xFFF) as i64) >> 12;
                let Some(nw0) = encode_adrp(w0 & 31, delta_pages) else {
                    return false;
                };
                *dst = nw0;
                return true;
            }
            if can_4words && *dst.add(2) == BR_X16 && *dst.add(3) == NOP {
                let fn_ptr = *(target as *const u64);
                write_veneer(fn_ptr);
                return true;
            }
        } else if (w1 & 0xFFC0_0000) == 0x9100_0000
            && can_4words
            && *dst.add(2) == BR_X16
            && *dst.add(3) == NOP
        {
            let off12 = ((w1 >> 10) & 0xFFF) as usize;
            write_veneer(target_page.wrapping_add(off12) as u64);
            return true;
        }
        let delta_pages = (target_page as i64).wrapping_sub((new_pc & !0xFFF) as i64) >> 12;
        if let Some(nw0) = encode_adrp(w0 & 31, delta_pages) {
            *dst = nw0;
            return true;
        }
        return false;
    }
    if w0 == NOP && (w1 & 0x9F00_0000) == 0x1000_0000 {
        let imm21 = sign_extend_21((((w1 >> 5) & 0x7_FFFF) << 2) | ((w1 >> 29) & 3));
        let target = ((old_pc + 4) as i64).wrapping_add(imm21) as usize;
        if can_4words && *dst.add(2) == BR_X16 && *dst.add(3) == NOP {
            write_veneer(target as u64);
            return true;
        }
        let delta_pages = ((target & !0xFFF) as i64).wrapping_sub((new_pc & !0xFFF) as i64) >> 12;
        let rd = w1 & 31;
        if let Some(nw0) = encode_adrp(rd, delta_pages) {
            *dst = nw0;
            *dst.add(1) = 0x9100_0000 | (((target as u32) & 0xFFF) << 10) | (rd << 5) | rd;
            return true;
        }
    }
    false
}

/// Clone a macOS `FEAT_LSE2`-trap static AOT code blob into `MAP_JIT` with per-bank
/// patch slabs and a sibling RW `__saot_got` copy so `patch_lse2_unaligned` patches
/// cross-16-byte-granule accesses on first fault across all code (including unseen
/// chapters) at any 64-bit ASLR address while keeping strict W^X.
#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
fn clone_static_to_jit(m: &RegisteredStaticModule) -> Option<(usize, usize, Arc<StaticJitClone>)> {
    if !jit_writable() || ((m.knobs >> 33) & 1) == 0 || m.lse2_banks.is_empty() || m.code_len == 0 {
        return None;
    }
    let code_len = m.code_len as usize;
    let slab0 = if code_len > (16 << 20) { 512 << 10 } else { 128 << 10 };
    let total = (slab0 + code_len + 0x3FFF) & !0x3FFF;
    let Some(region_ptr) = (unsafe { alloc_jit(total) }) else {
        log::warn!("exec_mem: {}: alloc_jit({total:#x}) failed; running __TEXT in place", m.name_lower);
        return None;
    };
    let region = region_ptr as usize;
    let new_code_base = region + slab0;

    let got_bytes = m.got_entries.len().saturating_mul(8);
    let (got_region, got_len, new_got_base) = if m.got_slots != 0 && got_bytes != 0 {
        let page_off = m.got_slots & 0xFFF;
        let alloc_len = (page_off + got_bytes + 0x3FFF) & !0x3FFF;
        let Some(gp) = (unsafe { alloc_rw_near(region, region + total, alloc_len) }) else {
            unsafe { free_jit(region_ptr, total) };
            log::warn!(
                "exec_mem: {}: alloc_rw_near({alloc_len:#x}) near {region:#x} failed; running __TEXT in place",
                m.name_lower
            );
            return None;
        };
        let gr = gp as usize;
        (gr, alloc_len, gr + page_off)
    } else {
        (0, 0, 0)
    };
    let old_got_lo = m.got_slots;
    let old_got_hi = old_got_lo.saturating_add(got_bytes);

    struct WriteProtectGuard;
    impl Drop for WriteProtectGuard {
        fn drop(&mut self) {
            unsafe { jit_write_protect(true) };
        }
    }
    unsafe { jit_write_protect(false) };
    let guard = WriteProtectGuard;
    unsafe {
        core::ptr::copy_nonoverlapping(m.code_base as *const u8, new_code_base as *mut u8, code_len);
        for &off in m.lse2_adrps {
            let off_u = off as usize;
            if (off_u & 3) != 0
                || off_u + 8 > code_len
                || !relocate_static_site(
                    (new_code_base + off_u) as *mut u32,
                    off_u + 16 <= code_len,
                    m.code_base + off_u,
                    new_code_base + off_u,
                    old_got_lo,
                    old_got_hi,
                    new_got_base,
                )
            {
                drop(guard);
                free_jit(region_ptr, total);
                if got_region != 0 {
                    let _ = munmap(got_region as *mut u8, got_len);
                }
                log::warn!(
                    "exec_mem: {}: cannot relocate LSE2 site at {off:#x} (new_base={new_code_base:#x}); running __TEXT in place",
                    m.name_lower
                );
                return None;
            }
        }
        icache_invalidate(region_ptr, total);
    }
    drop(guard);

    let stubs = super::jit::AOT_STUBS_BYTES;
    let reach = |a: usize, b: usize| a.abs_diff(b) < (128usize << 20);
    let mut lse2_slots = Vec::with_capacity(m.lse2_banks.len());
    for (bi, &bo_u32) in m.lse2_banks.iter().enumerate() {
        let bo = bo_u32 as usize;
        let b_end = m.lse2_banks.get(bi + 1).map_or(code_len, |&next| next as usize).min(code_len);
        let (code_lo, code_hi, slab_lo, slab_hi) = if bi == 0 {
            (new_code_base + stubs, new_code_base + b_end, region, region + slab0)
        } else if m.lse2_slab_bytes != 0 {
            let sl = new_code_base + bo + stubs;
            let sh = sl + m.lse2_slab_bytes as usize;
            (sh, new_code_base + b_end, sl, sh)
        } else {
            continue;
        };
        if code_lo < code_hi && slab_lo < slab_hi && reach(code_lo, slab_hi) && reach(slab_hi, code_lo) {
            if let Some(slot) = super::jit::register_lse2_region(code_lo, code_hi, slab_lo, slab_hi) {
                lse2_slots.push(slot);
            }
        }
    }
    if m.lse2_banks.len() > 1 && m.lse2_slab_bytes == 0 {
        log::warn!("exec_mem: {}: multi-bank static LSE2 module lacks inline secondary slabs; only bank 0 self-patches", m.name_lower);
    }
    // Release clean file-backed __TEXT,__saot_code interior pages from RSS after cloning.
    let adv_lo = (m.code_base + 0x3FFF) & !0x3FFF;
    let adv_hi = (m.code_base + code_len) & !0x3FFF;
    if adv_hi > adv_lo {
        const MADV_DONTNEED: i32 = 4;
        unsafe {
            let _ = madvise(adv_lo as *mut u8, adv_hi - adv_lo, MADV_DONTNEED);
        }
    }
    Some((
        new_code_base,
        new_got_base,
        Arc::new(StaticJitClone { region, len: total, got_region, got_len, lse2_slots }),
    ))
}

fn retire_static_range(base: u64, end: u64) {
    // Include queued bindings even when the published block count is zero.
    let mut state = STATIC_BOUND.write().unwrap_or_else(|e| e.into_inner());
    let old = state.modules.len();
    state.modules.retain(|b| {
        let keep = b.guest_end <= base || b.guest_base >= end;
        #[cfg(all(target_arch = "aarch64", target_os = "macos"))]
        if !keep {
            retain_or_retire_static_jit(b);
        }
        keep
    });
    if old != state.modules.len() {
        state.changed();
    }
}

pub(in crate::emu) fn bind_static_aot_if(
    name: &str,
    guest_base: usize,
    guest_size: usize,
    matches_hash: impl Fn([u64; 2]) -> bool,
) -> usize {
    try_bind_static_aot(name, guest_base, guest_size, Some(&matches_hash))
}

fn try_bind_static_aot(
    name: &str,
    guest_base: usize,
    guest_size: usize,
    matches_hash: Option<&dyn Fn([u64; 2]) -> bool>,
) -> usize {
    if exec_mode() == ExecMode::InterpreterOnly || guest_base == 0 || guest_size == 0 {
        return 0;
    }
    let Some(end) = guest_base.checked_add(guest_size) else { return 0 };
    let reject = || {
        // Only the loader reports an actual remap. A failed manual
        // address-only lookup must leave an existing binding alone.
        if matches_hash.is_some() {
            retire_static_range(guest_base as u64, end as u64);
        }
        0
    };
    let name_lower = norm_module_name(name);
    let reg = STATIC_REGISTERED.read().unwrap_or_else(|e| e.into_inner());
    let Some(m) = reg.iter().find(|m| m.name_lower == name_lower) else {
        return reject();
    };
    if m.compiled_image_base != 0 && m.compiled_image_base != guest_base as u64 {
        log::warn!(
            "exec_mem: static AOT module {name_lower} compiled for base {:#x}, but PE mapped at {guest_base:#x}; skipping static AOT (falling back to interpreter)",
            m.compiled_image_base
        );
        return reject();
    }
    if m.image_size != 0 && m.image_size != guest_size as u64 {
        log::warn!(
            "exec_mem: static AOT module {name_lower} compiled for image size {:#x}, but PE size is {guest_size:#x}; skipping static AOT",
            m.image_size
        );
        return reject();
    }
    if let Some(expected) = m.image_hash {
        if !matches_hash.is_some_and(|check| check(expected)) {
            log::warn!("exec_mem: static AOT module {name_lower} image hash mismatch or unavailable; skipping static AOT");
            return reject();
        }
    }
    let count = m.entries.len();
    #[cfg(all(target_arch = "aarch64", target_os = "macos"))]
    let (exec_code_base, exec_got_slots, jit_clone) = match clone_static_to_jit(m) {
        Some((base, got, clone)) => (base, got, Some(clone)),
        None => (m.code_base, m.got_slots, None),
    };
    #[cfg(not(all(target_arch = "aarch64", target_os = "macos")))]
    let (exec_code_base, exec_got_slots) = (m.code_base, m.got_slots);
    let enter_addr = if m.code_len > 0 && m.enter_off < m.code_len {
        exec_code_base.wrapping_add(m.enter_off as usize)
    } else {
        0
    };
    let lookup_rip_addr = if m.code_len > 0 && m.lookup_rip_off < m.code_len {
        exec_code_base.wrapping_add(m.lookup_rip_off as usize)
    } else {
        0
    };
    let has_ras = (m.flags & STATIC_AOT_MOD_HAS_RAS) != 0;
    // Before any static AOT reader is active (initial PE/DLL load, before
    // `exe::set_base`, `register_image`, and hooks finish), `jmp [IAT]` thunks
    // cannot yet resolve; defer `populate_static_got` to
    // `validate_static_aot_routes()` / `static_routes_current()` (`state.changed()`
    // below arms `STATIC_ROUTES_GEN = usize::MAX`). Once readers are active
    // (late `LoadLibrary`), populate GOT slots before publishing into the probe.
    #[cfg(target_arch = "aarch64")]
    if !m.got_entries.is_empty() && STATIC_READERS_ACTIVE.load(Ordering::Acquire) {
        if let Err(va) = populate_static_got(guest_base as u64, end as u64, exec_got_slots, m.got_entries) {
            log::warn!(
                "exec_mem: static AOT module {name_lower} direct GOT plain-call target {va:#x} unavailable; skipping static AOT"
            );
            return reject();
        }
    }
    #[cfg(all(target_arch = "aarch64", target_os = "macos"))]
    let cloned = jit_clone.is_some();
    #[cfg(not(all(target_arch = "aarch64", target_os = "macos")))]
    let cloned = false;
    let bound = BoundStaticModule {
        name_lower: m.name_lower.clone(),
        guest_base: guest_base as u64,
        guest_end: end as u64,
        code_base: exec_code_base,
        code_len: m.code_len,
        enter_addr,
        lookup_rip_addr,
        has_ras,
        entries: m.entries.clone(),
        #[cfg(target_arch = "aarch64")]
        entries_by_off: std::sync::OnceLock::new(),
        // Older signed objects still carry the entry classifications.
        // Hand-registered tables have no PE identity or guest mapping proof.
        #[cfg(target_arch = "aarch64")]
        routes: m.image_hash.map(|_| super::aot::StaticRouteChecks::new(m.extra_routes.clone())),
        #[cfg(target_arch = "aarch64")]
        got_slots: exec_got_slots,
        #[cfg(target_arch = "aarch64")]
        got_entries: m.got_entries,
        #[cfg(all(target_arch = "aarch64", target_os = "macos"))]
        jit_clone,
    };
    {
        let mut state = STATIC_BOUND.write().unwrap_or_else(|e| e.into_inner());
        state.modules.retain(|b| {
            let keep = b.name_lower != bound.name_lower
                && (b.guest_end <= bound.guest_base || b.guest_base >= bound.guest_end);
            #[cfg(all(target_arch = "aarch64", target_os = "macos"))]
            if !keep {
                retain_or_retire_static_jit(b);
            }
            keep
        });
        state.modules.push(bound);
        state.changed();
    }
    let [hash_a, hash_b] = m.image_hash.unwrap_or_default();
    log::info!(
        "exec_mem: bound static AOT module {name_lower} at {guest_base:#x}..{:#x} ({count} blocks, enter={enter_addr:#x}, ras={has_ras}, jit_clone={cloned}, knobs={:#x}, hash={:016x}{:016x})",
        end,
        m.knobs,
        hash_a,
        hash_b,
    );
    count
}

#[inline(always)]
fn mark_static_readers_active() {
    if !STATIC_READERS_ACTIVE.load(Ordering::Relaxed) {
        STATIC_READERS_ACTIVE.store(true, Ordering::Relaxed);
        core::sync::atomic::fence(Ordering::SeqCst);
    }
}

/// Active signed `__TEXT` entry stub `(enter_addr, lookup_rip_addr, has_ras)` for
/// zero-`MAP_JIT` static AOT execution, if at least one executable static module is bound.
#[inline]
pub fn static_aot_enter_stub() -> Option<(usize, usize, bool)> {
    mark_static_readers_active();
    let enter = STATIC_ENTER.load(Ordering::Acquire);
    if enter == 0 {
        return None;
    }
    let lr = STATIC_LOOKUP_RIP.load(Ordering::Acquire);
    let ras = STATIC_HAS_RAS.load(Ordering::Acquire);
    Some((enter, lr, ras))
}

/// Shared heap probe table address for bound static AOT blocks (`0` if none).
#[inline]
pub fn static_probe_table() -> usize {
    mark_static_readers_active();
    STATIC_PROBE.load(Ordering::Acquire)
}

/// True if at least one static AOT module is currently bound.
#[inline]
pub fn has_bound_static_aot() -> bool {
    STATIC_BOUND_BLOCKS.load(Ordering::Acquire) != 0
}

/// Resolve a single host PC inside bound static AOT modules to
/// `(module_name_lower, guest_base, guest_ip, sub_off)` (`guest_ip == 0` when `pc` lies in
/// the bank-0 shared stub area before the first block entry). Never blocks on `STATIC_BOUND`.
#[cfg(target_arch = "aarch64")]
pub(in crate::emu) fn resolve_static_host_pc(pc: usize) -> Option<(String, usize, u64, u32)> {
    let state = STATIC_BOUND.try_read().ok()?;
    for m in &state.modules {
        let lo = m.code_base;
        let hi = lo.saturating_add(m.code_len as usize);
        if pc < lo || pc >= hi {
            continue;
        }
        let rel = (pc - lo) as u32;
        if rel < super::jit::AOT_STUBS_BYTES as u32 {
            return Some((m.name_lower.clone(), m.guest_base as usize, 0, rel));
        }
        let by_off = m.entries_by_off.get_or_init(|| {
            let mut v: Vec<(u32, u32)> =
                m.entries.as_slice().iter().map(|e| (e.code_offset, e.rva)).collect();
            v.sort_unstable_by_key(|&(off, _)| off);
            v.into_boxed_slice()
        });
        let i = by_off.partition_point(|&(off, _)| off <= rel);
        if let Some(j) = i.checked_sub(1) {
            let (boff, rva) = by_off[j];
            return Some((
                m.name_lower.clone(),
                m.guest_base as usize,
                m.guest_base.wrapping_add(u64::from(rva)),
                rel - boff,
            ));
        }
        return Some((m.name_lower.clone(), m.guest_base as usize, 0, 0x2000_0000 | (rel & 0x1FFF_FFFF)));
    }
    None
}

/// Resolve host PCs inside bound static AOT modules to `(module_name_lower, guest_base, block_rva)`.
/// Uses `try_read()` so it is safe to call from exit/watchdog hooks without risking deadlock.
#[cfg(target_arch = "aarch64")]
pub(in crate::emu) fn resolve_static_aot_pcs(pcs: &[usize]) -> Vec<(String, u64, u32)> {
    let Ok(state) = STATIC_BOUND.try_read() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for m in &state.modules {
        let lo = m.code_base;
        let hi = lo.saturating_add(m.code_len as usize);
        let hits: Vec<u32> = pcs
            .iter()
            .copied()
            .filter(|&pc| pc >= lo && pc < hi)
            .map(|pc| (pc - lo) as u32)
            .collect();
        if hits.is_empty() {
            continue;
        }
        let slice = m.entries.as_slice();
        if hits.len() <= 4 {
            for rel in hits {
                let mut best: Option<(u32, u32)> = None;
                for e in slice {
                    if e.code_offset <= rel && best.is_none_or(|(bo, _)| e.code_offset > bo) {
                        best = Some((e.code_offset, e.rva));
                    }
                }
                if let Some((_, rva)) = best {
                    out.push((m.name_lower.clone(), m.guest_base, rva));
                }
            }
        } else {
            let mut by_off: Vec<(u32, u32)> =
                slice.iter().map(|e| (e.code_offset, e.rva)).collect();
            by_off.sort_unstable_by_key(|&(off, _)| off);
            for rel in hits {
                let i = by_off.partition_point(|&(off, _)| off <= rel);
                if let Some(j) = i.checked_sub(1) {
                    out.push((m.name_lower.clone(), m.guest_base, by_off[j].1));
                }
            }
        }
    }
    out
}

#[inline]
fn in_sorted_ranges(ranges: &[(u64, u64)], ip: u64) -> bool {
    if ranges.len() <= 8 {
        for &(s, e) in ranges {
            if ip < s {
                return false;
            }
            if ip < e {
                return true;
            }
        }
        false
    } else {
        let idx = ranges.partition_point(|&(s, _)| s <= ip);
        idx > 0 && ip < ranges[idx - 1].1
    }
}

#[inline(always)]
unsafe fn probe_static_table(probe_base: usize, guest_ip: u64) -> Option<usize> {
    if guest_ip == 0 {
        return None;
    }
    let hdr = probe_base as *const u64;
    let shift = *hdr;
    let mask = *hdr.add(1) as usize;
    let ents = hdr.add(2) as *const [u64; 2];
    let mut i = (guest_ip.wrapping_mul(STATIC_JMUL) >> shift) as usize & mask;
    loop {
        let [k, code] = *ents.add(i);
        if k == guest_ip {
            return if code != 0 { Some(code as usize) } else { None };
        }
        if k == 0 {
            return None;
        }
        i = (i + 1) & mask;
    }
}

/// Look up a statically linked, signed ARM64 AOT block for `guest_ip` (lock-free O(1)).
/// Returns `Some((host_code_addr, host_callable))`.
#[inline]
pub fn lookup_static_aot(guest_ip: u64) -> Option<(usize, bool)> {
    #[cfg(test)]
    TEST_STATIC_LOOKUPS.with(|c| c.set(c.get().wrapping_add(1)));

    mark_static_readers_active();
    let snap_ptr = STATIC_SNAP.load(Ordering::Acquire);
    if snap_ptr.is_null() {
        return None;
    }
    // SAFETY: once `mark_static_readers_active` runs, any subsequent publication retires
    // superseded snapshots into `RETIRED_STATIC` rather than dropping them.
    let snap = unsafe { &*snap_ptr };
    if guest_ip < snap.min_guest || guest_ip >= snap.max_guest {
        return None;
    }
    if snap.ranges.len() > 1 && !in_sorted_ranges(&snap.ranges, guest_ip) {
        return None;
    }
    if snap.probe_base != 0 {
        // SAFETY: `probe_base` points to an immutable leaked `[shift, mask, (ip, code) * cap]` table.
        if let Some(code) = unsafe { probe_static_table(snap.probe_base, guest_ip) } {
            return Some((code, false));
        }
    }
    if !snap.host_entries.is_empty() {
        if let Ok(idx) = snap.host_entries.binary_search_by_key(&guest_ip, |&(ip, _)| ip) {
            return Some((snap.host_entries[idx].1, true));
        }
    }
    None
}

/// Return `(registered_modules, bound_modules, bound_blocks)` for diagnostics.
pub fn static_aot_stats() -> (usize, usize, usize) {
    let reg = STATIC_REGISTERED.read().unwrap_or_else(|e| e.into_inner()).len();
    let state = STATIC_BOUND.read().unwrap_or_else(|e| e.into_inner());
    let bound = if state.initial_loader.is_some() { 0 } else { state.modules.len() };
    let blocks = STATIC_BOUND_BLOCKS.load(Ordering::Acquire);
    (reg, bound, blocks)
}

#[cfg(test)]
pub(crate) fn unregister_static_aot_for_test(name: &str) {
    let key = norm_module_name(name);
    STATIC_REGISTERED.write().unwrap().retain(|m| m.name_lower != key);
    let mut state = STATIC_BOUND.write().unwrap();
    state.modules.retain(|b| b.name_lower != key);
    state.changed();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exec_mode_parses_all_policies() {
        assert_eq!(ExecMode::parse(""), Some(ExecMode::Auto));
        assert_eq!(ExecMode::parse("auto"), Some(ExecMode::Auto));
        assert_eq!(ExecMode::parse("jit"), Some(ExecMode::JitWritable));
        assert_eq!(ExecMode::parse("static-aot"), Some(ExecMode::StaticAotOnly));
        assert_eq!(ExecMode::parse("no-jit"), Some(ExecMode::StaticAotOnly));
        assert_eq!(ExecMode::parse("interpreter"), Some(ExecMode::InterpreterOnly));
        assert_eq!(ExecMode::parse("bogus"), None);
    }

    #[test]
    fn static_aot_registry_register_bind_and_lookup() {
        let entries = [
            StaticAotEntry { rva: 0x2000, code_offset: 0x400, flags: STATIC_AOT_FLAG_HOST_CALLABLE },
            StaticAotEntry { rva: 0x1000, code_offset: 0x100, flags: 0 },
        ];
        register_static_aot_module("C:\\Game\\StaticUnitTest.DLL", 0x1_0000_0000, &entries);
        let bound = bind_static_aot_module("staticunittest.dll", 0x1_4000_0000, 0x10_0000);
        assert_eq!(bound, 2);

        assert_eq!(lookup_static_aot(0x1_4000_1000), Some((0x1_0000_0100, false)));
        assert_eq!(lookup_static_aot(0x1_4000_2000), Some((0x1_0000_0400, true)));
        assert_eq!(lookup_static_aot(0x1_4000_1500), None);
        assert_eq!(lookup_static_aot(0x1_5000_1000), None);
        assert_ne!(static_probe_table(), 0);

        unregister_static_aot_for_test("staticunittest.dll");
    }

    #[test]
    fn static_aot_desc_rejects_mismatched_base() {
        let name = std::ffi::CString::new("basecheck.dll").unwrap();
        let entries = [StaticAotEntry { rva: 0x1000, code_offset: 0x1000, flags: 0 }];
        let desc = StaticAotModuleDesc {
            magic: STATIC_AOT_DESC_MAGIC,
            version: STATIC_AOT_DESC_VERSION,
            knobs: 0,
            image_base: 0x1_8000_0000,
            image_size: 0x2_0000,
            image_hash: [0x11, 0x22],
            code_base: 0x3_0000_0000,
            code_len: 0x2000,
            enter_off: 0,
            lookup_rip_off: 0x200,
            flags: STATIC_AOT_MOD_HAS_RAS,
            entry_count: 1,
            _pad: 0,
            entries: entries.as_ptr(),
            module_name: name.as_ptr(),
            got_slots: core::ptr::null_mut(),
            got_entries: core::ptr::null(),
            got_count: 0,
            _got_pad: 0,
        };
        for version in [1, 2, 3, 4, 5] {
            let legacy_clock = StaticAotModuleDesc { version, ..desc };
            assert!(!unsafe { register_static_aot_desc(&legacy_clock) });
        }
        super::super::features::without_features(u8::MAX, || {
            let requires_aes = StaticAotModuleDesc { knobs: 1 << 19, ..desc };
            assert!(!unsafe { register_static_aot_desc(&requires_aes) });
        });
        assert!(unsafe { register_static_aot_desc(&desc) });
        assert_eq!(static_aot_preferred_base("basecheck.dll"), Some(0x1_8000_0000));
        let exe = std::ffi::CString::new("LayoutCheck.exe").unwrap();
        let main = StaticAotModuleDesc {
            module_name: exe.as_ptr(),
            image_base: 0x81_4000_0000,
            ..desc
        };
        assert!(unsafe { register_static_aot_desc(&main) });
        let windows = static_aot_dependency_windows("bin/LAYOUTCHECK.exe");
        assert!(windows.contains(&("basecheck.dll".into(), 0x1_8000_0000, 0x2_0000)));
        assert!(windows.iter().all(|(name, _, _)| name != "layoutcheck.exe"));
        unregister_static_aot_for_test("layoutcheck.exe");
        assert!(static_aot_dependency_windows("layoutcheck.exe").is_empty());
        // Wrong runtime base must honestly refuse binding.
        assert_eq!(bind_static_aot_module("basecheck.dll", 0x1_9000_0000, 0x2_0000), 0);
        // An address alone cannot prove the PE's executable bytes.
        assert_eq!(bind_static_aot_module("basecheck.dll", 0x1_8000_0000, 0x2_0000), 0);
        assert_eq!(bind_static_aot_if("basecheck.dll", 0x1_8000_0000, 0x2_0000, |h| h == [0x11, 0x22]), 1);
        assert_eq!(static_aot_enter_stub(), Some((0x3_0000_0000, 0x3_0000_0200, true)));
        unregister_static_aot_for_test("basecheck.dll");
    }

    #[test]
    #[cfg(target_arch = "aarch64")]
    fn resolve_static_host_pc_resolves_stub_and_blocks() {
        let name = std::ffi::CString::new("resolvepc.dll").unwrap();
        let stubs = super::super::jit::AOT_STUBS_BYTES as u32;
        let entries = [
            StaticAotEntry { rva: 0x2000, code_offset: stubs + 0x100, flags: 0 },
            StaticAotEntry { rva: 0x1000, code_offset: stubs + 0x300, flags: 0 },
        ];
        let desc = StaticAotModuleDesc {
            magic: STATIC_AOT_DESC_MAGIC,
            version: STATIC_AOT_DESC_VERSION,
            knobs: 0,
            image_base: 0x1_a000_0000,
            image_size: 0x2_0000,
            image_hash: [0x33, 0x44],
            code_base: 0x5_0000_0000,
            code_len: stubs + 0x800,
            enter_off: 0,
            lookup_rip_off: 0x200,
            flags: STATIC_AOT_MOD_HAS_RAS,
            entry_count: entries.len() as u32,
            _pad: 0,
            entries: entries.as_ptr(),
            module_name: name.as_ptr(),
            got_slots: core::ptr::null_mut(),
            got_entries: core::ptr::null(),
            got_count: 0,
            _got_pad: 0,
        };
        assert!(unsafe { register_static_aot_desc(&desc) });
        assert_eq!(bind_static_aot_if("resolvepc.dll", 0x1_a000_0000, 0x2_0000, |h| h == [0x33, 0x44]), 2);
        assert_eq!(resolve_static_host_pc(0x4_ffff_fffc), None);
        assert_eq!(
            resolve_static_host_pc(0x5_0000_0040),
            Some(("resolvepc.dll".into(), 0x1_a000_0000, 0, 0x40))
        );
        assert_eq!(
            resolve_static_host_pc(0x5_0000_0000 + stubs as usize + 0x124),
            Some(("resolvepc.dll".into(), 0x1_a000_0000, 0x1_a000_2000, 0x24))
        );
        assert_eq!(
            resolve_static_host_pc(0x5_0000_0000 + stubs as usize + 0x310),
            Some(("resolvepc.dll".into(), 0x1_a000_0000, 0x1_a000_1000, 0x10))
        );
        assert_eq!(resolve_static_host_pc(0x5_0000_0000 + stubs as usize + 0x800), None);
        unregister_static_aot_for_test("resolvepc.dll");
    }

    #[test]
    #[cfg(target_arch = "aarch64")]
    fn static_aot_checks_entry_and_external_hooks_without_evicting_other_modules() {
        const BASE: usize = 0x81_9100_0000;
        const OTHER: usize = 0x81_9200_0000;
        const EXTERNAL: u64 = 0x81_9300_0040;
        const NAME: &str = "hook_check.dll";
        #[repr(C)]
        struct Table {
            rows: [StaticAotEntry; 2],
            name: [u8; 15],
        }
        static TABLE: Table = Table {
            rows: [
                StaticAotEntry { rva: 0x100, code_offset: 0x80, flags: 0 },
                StaticAotEntry { rva: EXTERNAL as u32, code_offset: (EXTERNAL >> 32) as u32, flags: 0 },
            ],
            name: *b"hook_check.dll\0",
        };
        let desc = StaticAotModuleDesc {
            magic: STATIC_AOT_DESC_MAGIC,
            version: STATIC_AOT_DESC_VERSION,
            knobs: 0,
            image_base: BASE as u64,
            image_size: 0x10000,
            image_hash: [123, 456],
            code_base: 0x30000,
            code_len: 0x4000,
            enter_off: 0x20,
            lookup_rip_off: 0x40,
            flags: STATIC_AOT_MOD_HAS_ROUTE_CHECKS,
            entry_count: 1,
            _pad: 1,
            entries: TABLE.rows.as_ptr(),
            module_name: TABLE.name.as_ptr().cast(),
            got_slots: core::ptr::null_mut(),
            got_entries: core::ptr::null(),
            got_count: 0,
            _got_pad: 0,
        };
        for bad in [
            StaticAotModuleDesc { _pad: 2, ..desc },
            StaticAotModuleDesc { code_len: 0x80, ..desc },
            StaticAotModuleDesc { image_size: 0x100, ..desc },
        ] {
            assert!(!unsafe { register_static_aot_desc(&bad) });
        }
        assert!(unsafe { register_static_aot_desc(&desc) });
        register_static_aot_module("other_signed.dll", 0x40000, &TABLE.rows[..1]);
        let ip = BASE as u64 + 0x100;
        let other = OTHER as u64 + 0x100;
        assert_eq!(bind_static_aot_module("other_signed.dll", OTHER, 0x10000), 1);
        extern "C" fn host() -> u64 { 37 }
        let ptr = host as *const () as usize;
        for changed in [ip, EXTERNAL] {
            assert_eq!(bind_static_aot_if(NAME, BASE, 0x10000, |h| h == [123, 456]), 1);
            let generation = static_aot_gen();
            validate_static_aot_routes();
            assert_eq!(lookup_static_aot(ip), Some((0x30080, false)));
            crate::exe::register_native_address(EXTERNAL + 16, ptr);
            assert!(static_routes_current(crate::exe::va_gen()));
            assert_eq!(static_aot_gen(), generation);
            crate::exe::register_native_address(changed, ptr);
            assert!(!static_routes_current(crate::exe::va_gen()));
            assert_ne!(static_aot_gen(), generation);
            assert_eq!(lookup_static_aot(ip), None);
            assert_eq!(lookup_static_aot(other), Some((0x40080, false)));
            crate::exe::register_native_address(changed, 0);
            crate::exe::register_native_address(EXTERNAL + 16, 0);
        }
        unregister_static_aot_for_test(NAME);
        unregister_static_aot_for_test("other_signed.dll");
    }

    #[test]
    fn static_aot_initial_import_tree_publishes_once_and_rejects_stale_work() {
        const A: usize = 0x2_8800_0000;
        const B: usize = 0x2_9800_0000;
        let entries = [StaticAotEntry { rva: 12, code_offset: 8, flags: 0 }];
        register_static_aot_module("batch_a.dll", 0x90000, &entries);
        register_static_aot_module("batch_b.dll", 0xa0000, &entries);
        let bind_a = || assert_eq!(bind_static_aot_module("batch_a.dll", A, 0x1000), 1);
        let bind_b = || assert_eq!(bind_static_aot_module("batch_b.dll", B, 0x1000), 1);
        let start = static_aot_gen();
        let failed = with_initial_static_aot(|| {
            bind_a();
            Err::<(), _>("incomplete import tree")
        });
        assert!(failed.is_err());
        assert_eq!(static_aot_gen(), start);
        assert!(!has_bound_static_aot());
        with_initial_static_aot(|| {
            bind_b();
            // A different image remapped at this address before publication.
            assert_eq!(bind_static_aot_if("absent.exe", B, 0x1000, |_| true), 0);
            bind_a();
            assert_eq!(static_aot_stats().1, 0);
            assert_eq!(lookup_static_aot(A as u64 + 12), None);
            assert_eq!(static_aot_gen(), start);
            Ok::<_, ()>(())
        }).unwrap();
        assert_eq!(static_aot_gen(), start.wrapping_add(1).max(1));
        assert_eq!(lookup_static_aot(A as u64 + 12), Some((0x90008, false)));
        assert_eq!(lookup_static_aot(B as u64 + 12), None);
        // Once the first image is live, late DLLs must publish immediately.
        with_initial_static_aot(|| {
            bind_b();
            assert_eq!(lookup_static_aot(B as u64 + 12), Some((0xa0008, false)));
            Ok::<_, ()>(())
        }).unwrap();
        unregister_static_aot_for_test("batch_a.dll");
        unregister_static_aot_for_test("batch_b.dll");
    }

    #[test]
    fn static_aot_concurrent_loader_ends_initial_batch() {
        let entries = [StaticAotEntry { rva: 0, code_offset: 0, flags: 0 }];
        register_static_aot_module("boot.exe", 0xb0000, &entries);
        register_static_aot_module("foreign.dll", 0xc0000, &entries);
        let published = with_initial_static_aot(|| {
            assert_eq!(bind_static_aot_module("boot.exe", 0x10000, 0x1000), 1);
            std::thread::spawn(|| {
                assert_eq!(bind_static_aot_module("foreign.dll", 0x20000, 0x1000), 1);
                assert_eq!(lookup_static_aot(0x20000), Some((0xc0000, false)));
            }).join().unwrap();
            assert_eq!(lookup_static_aot(0x10000), Some((0xb0000, false)));
            Ok::<_, ()>(static_aot_gen())
        }).unwrap();
        assert_eq!(static_aot_gen(), published);
        unregister_static_aot_for_test("boot.exe");
        unregister_static_aot_for_test("foreign.dll");
    }

    #[test]
    fn static_aot_snapshot_ranges_generation_and_host_entries() {
        let g0 = static_aot_gen();
        assert_ne!(g0, 0);

        let mod_a = [
            StaticAotEntry { rva: 0x1000, code_offset: 0x100, flags: 0 },
            StaticAotEntry { rva: 0x2000, code_offset: 0x200, flags: STATIC_AOT_FLAG_HOST_CALLABLE },
        ];
        let mod_b = [
            StaticAotEntry { rva: 0x3000, code_offset: 0x300, flags: 0 },
            StaticAotEntry { rva: 0x4000, code_offset: 0x400, flags: STATIC_AOT_FLAG_HOST_CALLABLE },
        ];
        register_static_aot_module("snap_a.dll", 0x5_0000_0000, &mod_a);
        register_static_aot_module("snap_b.dll", 0x6_0000_0000, &mod_b);

        assert_eq!(bind_static_aot_module("snap_a.dll", 0x2_0000_0000, 0x1_0000), 2);
        let g1 = static_aot_gen();
        assert_ne!(g1, g0);
        assert_ne!(g1, 0);

        assert_eq!(bind_static_aot_module("snap_b.dll", 0x2_4000_0000, 0x1_0000), 2);
        let g2 = static_aot_gen();
        assert_ne!(g2, g1);

        // Snapshot exposes merged/sorted ranges and lock-free probe + host_entries lookup.
        let snap = unsafe { &*STATIC_SNAP.load(Ordering::Acquire) };
        assert_eq!(snap.min_guest, 0x2_0000_0000);
        assert_eq!(snap.max_guest, 0x2_4001_0000);
        assert_eq!(&*snap.ranges, &[(0x2_0000_0000, 0x2_0001_0000), (0x2_4000_0000, 0x2_4001_0000)]);
        assert_eq!(snap.host_entries.len(), 2);
        assert_ne!(snap.probe_base, 0);
        assert_eq!(snap.probe_base, static_probe_table());

        test_reset_static_lookups();
        assert_eq!(lookup_static_aot(0x1_FFFF_F000), None); // below min_guest
        assert_eq!(lookup_static_aot(0x2_2000_0000), None); // in gap between modules
        assert_eq!(lookup_static_aot(0x2_5000_0000), None); // above max_guest
        assert_eq!(lookup_static_aot(0x2_0000_1000), Some((0x5_0000_0100, false)));
        assert_eq!(lookup_static_aot(0x2_0000_2000), Some((0x5_0000_0200, true)));
        assert_eq!(lookup_static_aot(0x2_4000_3000), Some((0x6_0000_0300, false)));
        assert_eq!(lookup_static_aot(0x2_4000_4000), Some((0x6_0000_0400, true)));
        assert_eq!(lookup_static_aot(0x2_4000_3500), None); // inside range, absent entry
        assert_eq!(test_static_lookups(), 8);

        unregister_static_aot_for_test("snap_a.dll");
        let g3 = static_aot_gen();
        assert_ne!(g3, g2);
        assert_eq!(lookup_static_aot(0x2_0000_1000), None);
        assert_eq!(lookup_static_aot(0x2_4000_3000), Some((0x6_0000_0300, false)));

        unregister_static_aot_for_test("snap_b.dll");
        let g4 = static_aot_gen();
        assert_ne!(g4, g3);
        assert_eq!(lookup_static_aot(0x2_4000_3000), None);
        assert_eq!(static_probe_table(), 0);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn populate_static_got_tracks_qpc_xinput_and_disables_unmatched_iat() {
        use crate::emu::jit::{RELOC_HOST_FN, RELOC_QPC_STATE, RELOC_SLOT_VAL, RELOC_XINPUT_STATE};
        let iat_val: u64 = 0xDEAD_BEEF_1234_5678;
        let iat_ptr = (&iat_val as *const u64) as u64;
        let mut slots = [0x1111u64, 0x2222, 0x3333, 0x4444];
        let entries = [
            StaticAotGotEntry { kind: RELOC_QPC_STATE, bail: 0, _pad: [0; 6], va: 0, src: 0 },
            StaticAotGotEntry { kind: RELOC_XINPUT_STATE, bail: 0, _pad: [0; 6], va: 0, src: 0 },
            StaticAotGotEntry { kind: RELOC_SLOT_VAL, bail: 0, _pad: [0; 6], va: 0, src: iat_ptr },
            StaticAotGotEntry { kind: RELOC_HOST_FN, bail: 0, _pad: [0; 6], va: 0, src: iat_ptr },
        ];
        populate_static_got(0x1_0000_0000, 0x1_0001_0000, slots.as_mut_ptr() as usize, &entries)
            .expect("indirect unmatched IAT should succeed and disable slot");
        assert_eq!(slots[0], win32_rt::kernel32::time::qpc_fast_state_ptr() as u64);
        assert_eq!(slots[1], win32_rt::misc::xinput1_4::xinput_fast_table_ptr() as u64);
        assert_eq!(slots[2], u64::MAX, "unmatched SLOT_VAL must stay disabled");
        assert_eq!(slots[3], 0, "unmatched indirect HOST_FN must be cleared");
        // Direct (src == 0) unresolved HOST_FN fails closed with its VA.
        let mut direct_slot = [0u64; 1];
        let direct_entry = [StaticAotGotEntry {
            kind: RELOC_HOST_FN,
            bail: 0,
            _pad: [0; 6],
            va: 0xDEAD_BEEF_1234_9999,
            src: 0,
        }];
        assert_eq!(
            populate_static_got(0x1_0000_0000, 0x1_0001_0000, direct_slot.as_mut_ptr() as usize, &direct_entry),
            Err(0xDEAD_BEEF_1234_9999)
        );
    }

    #[cfg(all(target_arch = "aarch64", target_os = "macos"))]
    #[test]
    fn relocate_static_site_handles_got_copy_and_far_veneer() {
        let old_pc = 0x1_0000_4100usize;
        let new_pc = 0x70_0000_4100usize; // >400 GiB away
        let old_got = 0x1_2000_8230usize;
        let new_got = 0x70_1000_8230usize; // preserves page_off 0x230
        let slot_off = 0x10usize;
        let delta_old = ((old_got & !0xFFF) as i64 - (old_pc & !0xFFF) as i64) >> 12;
        let ldr = 0xF940_0000 | ((((old_got + slot_off) & 0xFFF) as u32 / 8) << 10) | (16 << 5) | 16;
        let mut pair = [encode_adrp(16, delta_old).unwrap(), ldr, 0, 0];
        assert!(unsafe {
            relocate_static_site(pair.as_mut_ptr(), true, old_pc, new_pc, old_got, old_got + 0x100, new_got)
        });
        assert_eq!(pair[1], ldr);
        let imm21 = sign_extend_21((((pair[0] >> 5) & 0x7_FFFF) << 2) | ((pair[0] >> 29) & 3));
        assert_eq!(((new_pc & !0xFFF) as i64 + (imm21 << 12)) as usize, new_got & !0xFFF);

        // Relaxed `nop; adr x16, target; br x16; nop` -> 64-bit literal veneer.
        let near = old_pc + 4 + 0x12345;
        let imm_adr = (near as i64 - (old_pc + 4) as i64) as u32;
        let adr = 0x1000_0010 | ((imm_adr & 3) << 29) | (((imm_adr >> 2) & 0x7_FFFF) << 5);
        let mut veneer = [0xD503_201F, adr, 0xD61F_0200, 0xD503_201F];
        assert!(unsafe {
            relocate_static_site(veneer.as_mut_ptr(), true, old_pc, new_pc, 0, 0, 0)
        });
        assert_eq!(veneer[0], 0x5800_0050);
        assert_eq!(veneer[1], 0xD61F_0200);
        assert_eq!((veneer[2] as u64) | ((veneer[3] as u64) << 32), near as u64);
    }
}
