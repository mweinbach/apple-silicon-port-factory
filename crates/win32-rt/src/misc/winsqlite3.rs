// Ported from Wine 11.23 dlls/winsqlite3/ and include/winsqlite/winsqlite3.h (LGPL-2.1-or-later)
//! `winsqlite3.dll`: Windows SQLite3 C API dynamically backed by system
//! `libsqlite3.dylib` via `libc::dlopen`/`dlsym` (works on both macOS and iOS).
//!
//! All `f64` exports (`sqlite3_bind_double`, `sqlite3_column_double`,
//! `sqlite3_result_double`, `sqlite3_value_double`) are exposed through
//! `crate::win64_bridge!` + `EXTRA_EXPORTS` for exact Win64 XMM ABI marshaling
//! on ARM64. Guest callback APIs (`sqlite3_exec`, custom destructors, busy/
//! progress/commit/rollback/update/trace/authorizer hooks, collations, virtual
//! tables, R*Tree queries and SQL functions) marshal through
//! `crate::call_guest8`. Native SQLite receives only native function
//! pointers. No Rust registry lock is held across a guest call.

use std::collections::HashMap;
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicPtr, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use crate::strings::{
    decode_cp, encode_cp, read_ansi_bytes_z, read_ansi_z, read_wide_units_z, read_wide_z, to_wide_z,
};

pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// SQLite3 result codes, column types, and constants
// ---------------------------------------------------------------------------

pub const SQLITE_OK: c_int = 0;
pub const SQLITE_ERROR: c_int = 1;
pub const SQLITE_INTERNAL: c_int = 2;
pub const SQLITE_PERM: c_int = 3;
pub const SQLITE_ABORT: c_int = 4;
pub const SQLITE_BUSY: c_int = 5;
pub const SQLITE_LOCKED: c_int = 6;
pub const SQLITE_NOMEM: c_int = 7;
pub const SQLITE_READONLY: c_int = 8;
pub const SQLITE_INTERRUPT: c_int = 9;
pub const SQLITE_IOERR: c_int = 10;
pub const SQLITE_CORRUPT: c_int = 11;
pub const SQLITE_NOTFOUND: c_int = 12;
pub const SQLITE_FULL: c_int = 13;
pub const SQLITE_CANTOPEN: c_int = 14;
pub const SQLITE_PROTOCOL: c_int = 15;
pub const SQLITE_EMPTY: c_int = 16;
pub const SQLITE_SCHEMA: c_int = 17;
pub const SQLITE_TOOBIG: c_int = 18;
pub const SQLITE_CONSTRAINT: c_int = 19;
pub const SQLITE_MISMATCH: c_int = 20;
pub const SQLITE_MISUSE: c_int = 21;
pub const SQLITE_NOLFS: c_int = 22;
pub const SQLITE_AUTH: c_int = 23;
pub const SQLITE_FORMAT: c_int = 24;
pub const SQLITE_RANGE: c_int = 25;
pub const SQLITE_NOTADB: c_int = 26;
pub const SQLITE_NOTICE: c_int = 27;
pub const SQLITE_WARNING: c_int = 28;
pub const SQLITE_ROW: c_int = 100;
pub const SQLITE_DONE: c_int = 101;

pub const SQLITE_INTEGER: c_int = 1;
pub const SQLITE_FLOAT: c_int = 2;
pub const SQLITE_TEXT: c_int = 3;
pub const SQLITE_BLOB: c_int = 4;
pub const SQLITE_NULL: c_int = 5;

pub const SQLITE_OPEN_READONLY: c_int = 0x0000_0001;
pub const SQLITE_OPEN_READWRITE: c_int = 0x0000_0002;
pub const SQLITE_OPEN_CREATE: c_int = 0x0000_0004;
pub const SQLITE_OPEN_URI: c_int = 0x0000_0040;
pub const SQLITE_OPEN_MEMORY: c_int = 0x0000_0080;

pub const SQLITE_STATIC: usize = 0;
pub const SQLITE_TRANSIENT: usize = usize::MAX;

const SQLITE_UTF8: c_int = 1;
const SQLITE_UTF16LE: c_int = 2;
const SQLITE_UTF16BE: c_int = 3;
const SQLITE_UTF16: c_int = 4;

const SQLITE_CONFIG_SINGLETHREAD: c_int = 1;
const SQLITE_CONFIG_MULTITHREAD: c_int = 2;
const SQLITE_CONFIG_SERIALIZED: c_int = 3;
const SQLITE_CONFIG_MEMSTATUS: c_int = 9;
const SQLITE_CONFIG_LOOKASIDE: c_int = 13;
const SQLITE_CONFIG_URI: c_int = 17;
const SQLITE_CONFIG_COVERING_INDEX_SCAN: c_int = 20;
const SQLITE_CONFIG_MMAP_SIZE: c_int = 22;
const SQLITE_CONFIG_STMTJRNL_SPILL: c_int = 26;
const SQLITE_CONFIG_SMALL_MALLOC: c_int = 27;
const SQLITE_CONFIG_SORTERREF_SIZE: c_int = 28;
const SQLITE_CONFIG_MEMDB_MAXSIZE: c_int = 29;

const SQLITE_DBCONFIG_MAINDBNAME: c_int = 1000;
const SQLITE_DBCONFIG_ENABLE_FKEY: c_int = 1002;
const SQLITE_DBCONFIG_ENABLE_TRIGGER: c_int = 1003;
const SQLITE_DBCONFIG_ENABLE_FTS3_TOKENIZER: c_int = 1004;
const SQLITE_DBCONFIG_ENABLE_LOAD_EXTENSION: c_int = 1005;
const SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE: c_int = 1006;
const SQLITE_DBCONFIG_ENABLE_QPSG: c_int = 1007;
const SQLITE_DBCONFIG_TRIGGER_EQP: c_int = 1008;
const SQLITE_DBCONFIG_RESET_DATABASE: c_int = 1009;
const SQLITE_DBCONFIG_DEFENSIVE: c_int = 1010;
const SQLITE_DBCONFIG_WRITABLE_SCHEMA: c_int = 1011;
const SQLITE_DBCONFIG_LEGACY_ALTER_TABLE: c_int = 1012;
const SQLITE_DBCONFIG_DQS_DML: c_int = 1013;
const SQLITE_DBCONFIG_DQS_DDL: c_int = 1014;
const SQLITE_DBCONFIG_ENABLE_VIEW: c_int = 1015;
const SQLITE_DBCONFIG_LEGACY_FILE_FORMAT: c_int = 1016;
const SQLITE_DBCONFIG_TRUSTED_SCHEMA: c_int = 1017;

// Global data exports (aligned with winsqlite3.spec)
// Own the exported bytes so the PE can address them in the constant-data
// section independently of compiler-generated C string literals.
static SQLITE3_VERSION_DATA: [u8; 7] = *b"3.43.2\0";
static SQLITE3_DATA_DIRECTORY: AtomicPtr<c_char> = AtomicPtr::new(std::ptr::null_mut());
static SQLITE3_TEMP_DIRECTORY: AtomicPtr<c_char> = AtomicPtr::new(std::ptr::null_mut());
static SQLITE3_FTS3_MAY_BE_CORRUPT: AtomicI32 = AtomicI32::new(0);

// ---------------------------------------------------------------------------
// Dynamic loader for Apple system `/usr/lib/libsqlite3.dylib` (macOS + iOS)
// ---------------------------------------------------------------------------

struct SqliteLib {
    handle: *mut c_void,
}

// SAFETY: dlopen handle is process-global and dlsym is thread-safe on Darwin.
unsafe impl Send for SqliteLib {}
unsafe impl Sync for SqliteLib {}

impl SqliteLib {
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    fn open() -> Option<Self> {
        const CANDIDATES: &[&[u8]] = &[
            b"/usr/lib/libsqlite3.dylib\0",
            b"libsqlite3.dylib\0",
        ];
        unsafe {
            for path in CANDIDATES {
                let h = libc::dlopen(
                    path.as_ptr().cast::<c_char>(),
                    libc::RTLD_LAZY | libc::RTLD_LOCAL,
                );
                if !h.is_null() {
                    return Some(Self { handle: h });
                }
            }
        }
        None
    }

    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    fn open() -> Option<Self> {
        None
    }

    unsafe fn sym<T: Copy>(&self, name_z: &[u8]) -> Option<T> {
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        {
            let p = libc::dlsym(self.handle, name_z.as_ptr().cast::<c_char>());
            if p.is_null() {
                None
            } else {
                Some(std::mem::transmute_copy::<*mut c_void, T>(&p))
            }
        }
        #[cfg(not(any(target_os = "macos", target_os = "ios")))]
        {
            let _ = (self.handle, name_z);
            None
        }
    }
}

fn lib() -> Option<&'static SqliteLib> {
    static LIB: OnceLock<Option<SqliteLib>> = OnceLock::new();
    LIB.get_or_init(SqliteLib::open).as_ref()
}

macro_rules! sql_sym {
    ($name:literal, $ty:ty) => {{
        static CELL: OnceLock<Option<$ty>> = OnceLock::new();
        *CELL.get_or_init(|| {
            lib().and_then(|l| unsafe { l.sym::<$ty>(concat!($name, "\0").as_bytes()) })
        })
    }};
}

// ---------------------------------------------------------------------------
// Path translation & aligned buffer helpers
// ---------------------------------------------------------------------------

fn translate_sqlite_path(raw: &str) -> String {
    if raw.is_empty() || raw == ":memory:" {
        return raw.to_string();
    }
    if let Some(rest) = raw.strip_prefix("file:") {
        if rest.starts_with(":memory:") || rest.starts_with("?") || rest.is_empty() {
            return raw.to_string();
        }
        let (path_part, query_part) = match rest.find('?') {
            Some(q) => (&rest[..q], &rest[q..]),
            None => (rest, ""),
        };
        let normalized = path_part.trim_start_matches('/');
        if normalized.len() >= 2 && normalized.as_bytes()[1] == b':' {
            if let Some(host) = crate::path::to_host(normalized) {
                return format!("file:{}{}", host.to_string_lossy(), query_part);
            }
        }
        return raw.to_string();
    }
    let bytes = raw.as_bytes();
    let looks_win = (bytes.len() >= 2 && bytes[1] == b':') || raw.contains('\\');
    if looks_win {
        if let Some(host) = crate::path::to_host(raw) {
            return host.to_string_lossy().into_owned();
        }
    } else if !raw.starts_with('/') {
        if let Some(host) = crate::path::to_host(raw) {
            return host.to_string_lossy().into_owned();
        }
    }
    raw.to_string()
}

fn to_cstring_lossy(s: &str) -> CString {
    CString::new(s).unwrap_or_else(|_| {
        let cleaned: Vec<u8> = s.bytes().filter(|&b| b != 0).collect();
        CString::new(cleaned).unwrap_or_default()
    })
}

unsafe fn copy_aligned_u16_z(ptr: *const u16) -> Vec<u16> {
    let mut v = read_wide_units_z(ptr, 16 * 1024 * 1024);
    v.push(0);
    v
}

unsafe fn invoke_custom_destructor(dtor: usize, ptr: *const c_void) {
    if dtor != SQLITE_STATIC && dtor != SQLITE_TRANSIENT && !ptr.is_null() {
        let _ = crate::call_guest8(dtor, ptr as u64, 0, 0, 0, 0, 0, 0, 0);
    }
}

fn callable(address: usize) -> bool {
    address != 0
        && !crate::is_unregistered_host_text(address)
        && crate::kernel32::memory::inaccessible(address, 1, false).is_none()
}

// A statement, context or value is a native SQLite allocation,
// unlike the guest's (potentially unaligned) input and output buffers.
fn mapped_sqlite_handle(handle: *mut c_void) -> bool {
    !handle.is_null()
        && handle.cast::<usize>().is_aligned()
        && crate::kernel32::memory::inaccessible(handle as usize, size_of::<usize>(), false).is_none()
}

mod allocations;
mod connections;
mod extensions;
mod prepare;
mod sqlite187;
mod values;
mod vfs;
use connections::connections;

// A virtual table can supply arbitrary-length SQL or a pointer type name.
// Check each guest page through the NUL before giving the pointer to SQLite.
unsafe fn readable_sqlite_text(mut text: *const c_char) -> bool {
    if text.is_null() {
        return false;
    }
    loop {
        let span = 4096 - (text as usize & 4095);
        if crate::kernel32::memory::inaccessible(text as usize, span, false).is_some() {
            return false;
        }
        for i in 0..span {
            if text.add(i).read() == 0 {
                return true;
            }
        }
        text = text.wrapping_add(span);
    }
}

unsafe fn alloc_sqlite_cstring(s: &str) -> *mut c_char {
    let bytes = s.as_bytes();
    let p = sqlite3_malloc((bytes.len() + 1) as c_int) as *mut u8;
    if p.is_null() {
        return std::ptr::null_mut();
    }
    if !bytes.is_empty() {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
    }
    std::ptr::write_unaligned(p.add(bytes.len()), 0u8);
    p as *mut c_char
}

// ---------------------------------------------------------------------------
// Per-connection guest callback trampolines (never pass raw x86-64 fn ptrs)
// ---------------------------------------------------------------------------

struct GuestHook {
    guest_fn: usize,
    guest_arg: usize,
}

struct GuestFuncCtx {
    x_func: usize,
    x_step: usize,
    x_final: usize,
    x_value: usize,
    x_inverse: usize,
    x_destroy: usize,
    guest_arg: usize,
}

struct GuestCollationCtx {
    x_compare: usize,
    x_destroy: usize,
    guest_arg: usize,
}

static NEXT_DB_HOOKS_GEN: AtomicU64 = AtomicU64::new(1);

struct DbHooks {
    generation: u64,
    gc_registered: bool,
    vfs: Option<Arc<vfs::Bridge>>,
    busy: Option<Box<GuestHook>>,
    progress: Option<Box<GuestHook>>,
    commit: Option<Box<GuestHook>>,
    rollback: Option<Box<GuestHook>>,
    update: Option<Box<GuestHook>>,
    trace: Option<Box<GuestHook>>,
    profile: Option<Box<GuestHook>>,
    authorizer: Option<Box<GuestHook>>,
    wal: Option<Box<GuestHook>>,
    collation_needed: Option<Box<GuestHook>>,
}

impl Default for DbHooks {
    fn default() -> Self {
        Self {
            generation: NEXT_DB_HOOKS_GEN.fetch_add(1, Ordering::Relaxed),
            gc_registered: false,
            vfs: None,
            busy: None,
            progress: None,
            commit: None,
            rollback: None,
            update: None,
            trace: None,
            profile: None,
            authorizer: None,
            wal: None,
            collation_needed: None,
        }
    }
}

fn db_hooks_map() -> &'static Mutex<HashMap<usize, DbHooks>> {
    static MAP: OnceLock<Mutex<HashMap<usize, DbHooks>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

struct DbCleanupToken {
    db_key: usize,
    generation: u64,
    armed: Arc<AtomicBool>,
}

unsafe extern "C" fn db_hooks_sentinel_func(
    _ctx: *mut c_void,
    _argc: c_int,
    _argv: *mut *mut c_void,
) {}

unsafe extern "C" fn db_hooks_destroy_trampoline(p: *mut c_void) {
    if p.is_null() {
        return;
    }
    let token = Box::from_raw(p as *mut DbCleanupToken);
    if !token.armed.load(Ordering::Acquire) {
        return;
    }
    let removed = {
        let mut map = db_hooks_map().lock().unwrap_or_else(|e| e.into_inner());
        if map
            .get(&token.db_key)
            .is_some_and(|h| h.generation == token.generation)
        {
            map.remove(&token.db_key)
        } else {
            None
        }
    };
    drop(removed);
}

/// Register a connection-lifetime sentinel function on `db` via
/// `sqlite3_create_function_v2` so its `xDestroy` callback frees `DbHooks` at
/// the exact moment SQLite destroys `db` — including after deferred
/// `sqlite3_close_v2` when outstanding statements/blobs/backups are finalized.
unsafe fn ensure_db_hooks_gc(db: *mut c_void) {
    if db.is_null() {
        return;
    }
    let key = db as usize;
    let generation = {
        let mut map = db_hooks_map().lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = map.get_mut(&key) else {
            return;
        };
        if entry.gc_registered {
            return;
        }
        entry.gc_registered = true;
        entry.generation
    };
    let Some(create_fn) = sql_sym!(
        "sqlite3_create_function_v2",
        unsafe extern "C" fn(
            *mut c_void,
            *const c_char,
            c_int,
            c_int,
            *mut c_void,
            Option<unsafe extern "C" fn(*mut c_void, c_int, *mut *mut c_void)>,
            Option<unsafe extern "C" fn(*mut c_void, c_int, *mut *mut c_void)>,
            Option<unsafe extern "C" fn(*mut c_void)>,
            Option<unsafe extern "C" fn(*mut c_void)>,
        ) -> c_int
    ) else {
        let mut map = db_hooks_map().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = map.get_mut(&key) {
            if entry.generation == generation {
                entry.gc_registered = false;
            }
        }
        return;
    };
    let armed = Arc::new(AtomicBool::new(false));
    let token = Box::into_raw(Box::new(DbCleanupToken {
        db_key: key,
        generation,
        armed: Arc::clone(&armed),
    }));
    let rc = create_fn(
        db,
        b"\x01__pf_winsqlite3_hooks_gc\0".as_ptr() as *const c_char,
        0,
        SQLITE_UTF8,
        token as *mut c_void,
        Some(db_hooks_sentinel_func),
        None,
        None,
        Some(db_hooks_destroy_trampoline),
    );
    if rc == SQLITE_OK {
        armed.store(true, Ordering::Release);
    } else {
        // SQLite invokes xDestroy on failure except SQLITE_MISUSE; `armed == false`
        // ensures xDestroy drops only the token without touching active DbHooks.
        if rc == SQLITE_MISUSE {
            drop(Box::from_raw(token));
        }
        let mut map = db_hooks_map().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = map.get_mut(&key) {
            if entry.generation == generation {
                entry.gc_registered = false;
            }
        }
    }
}

unsafe fn set_db_hook(
    db: *mut c_void,
    hook: Option<Box<GuestHook>>,
    slot: impl FnOnce(&mut DbHooks) -> &mut Option<Box<GuestHook>>,
) -> Option<Box<GuestHook>> {
    let install = hook.is_some();
    let prev = {
        let mut map = db_hooks_map().lock().unwrap_or_else(|e| e.into_inner());
        if install {
            std::mem::replace(slot(map.entry(db as usize).or_default()), hook)
        } else if let Some(entry) = map.get_mut(&(db as usize)) {
            std::mem::replace(slot(entry), None)
        } else {
            None
        }
    };
    if install {
        ensure_db_hooks_gc(db);
    }
    prev
}

unsafe extern "C" fn busy_trampoline(ctx: *mut c_void, count: c_int) -> c_int {
    if ctx.is_null() {
        return 0;
    }
    let h = &*(ctx as *const GuestHook);
    crate::call_guest8(h.guest_fn, h.guest_arg as u64, count as u64, 0, 0, 0, 0, 0, 0) as c_int
}

unsafe extern "C" fn progress_trampoline(ctx: *mut c_void) -> c_int {
    if ctx.is_null() {
        return 0;
    }
    let h = &*(ctx as *const GuestHook);
    crate::call_guest8(h.guest_fn, h.guest_arg as u64, 0, 0, 0, 0, 0, 0, 0) as c_int
}

unsafe extern "C" fn commit_trampoline(ctx: *mut c_void) -> c_int {
    if ctx.is_null() {
        return 0;
    }
    let h = &*(ctx as *const GuestHook);
    crate::call_guest8(h.guest_fn, h.guest_arg as u64, 0, 0, 0, 0, 0, 0, 0) as c_int
}

unsafe extern "C" fn rollback_trampoline(ctx: *mut c_void) {
    if ctx.is_null() {
        return;
    }
    let h = &*(ctx as *const GuestHook);
    let _ = crate::call_guest8(h.guest_fn, h.guest_arg as u64, 0, 0, 0, 0, 0, 0, 0);
}

unsafe extern "C" fn update_trampoline(
    ctx: *mut c_void,
    op: c_int,
    db_name: *const c_char,
    table_name: *const c_char,
    rowid: i64,
) {
    if ctx.is_null() {
        return;
    }
    let h = &*(ctx as *const GuestHook);
    let _ = crate::call_guest8(
        h.guest_fn,
        h.guest_arg as u64,
        op as u64,
        db_name as u64,
        table_name as u64,
        rowid as u64,
        0,
        0,
        0,
    );
}

unsafe extern "C" fn trace_trampoline(ctx: *mut c_void, sql: *const c_char) {
    if ctx.is_null() {
        return;
    }
    let h = &*(ctx as *const GuestHook);
    let _ = crate::call_guest8(h.guest_fn, h.guest_arg as u64, sql as u64, 0, 0, 0, 0, 0, 0);
}

unsafe extern "C" fn trace_v2_trampoline(
    mask: u32,
    ctx: *mut c_void,
    p: *mut c_void,
    x: *mut c_void,
) -> c_int {
    if ctx.is_null() {
        return 0;
    }
    let h = &*(ctx as *const GuestHook);
    crate::call_guest8(
        h.guest_fn,
        mask as u64,
        h.guest_arg as u64,
        p as u64,
        x as u64,
        0,
        0,
        0,
        0,
    ) as c_int
}

unsafe extern "C" fn profile_trampoline(ctx: *mut c_void, sql: *const c_char, ns: u64) {
    if ctx.is_null() {
        return;
    }
    let h = &*(ctx as *const GuestHook);
    let _ = crate::call_guest8(h.guest_fn, h.guest_arg as u64, sql as u64, ns, 0, 0, 0, 0, 0);
}

unsafe extern "C" fn authorizer_trampoline(
    ctx: *mut c_void,
    code: c_int,
    a1: *const c_char,
    a2: *const c_char,
    a3: *const c_char,
    a4: *const c_char,
) -> c_int {
    if ctx.is_null() {
        return 0;
    }
    let h = &*(ctx as *const GuestHook);
    crate::call_guest8(
        h.guest_fn,
        h.guest_arg as u64,
        code as u64,
        a1 as u64,
        a2 as u64,
        a3 as u64,
        a4 as u64,
        0,
        0,
    ) as c_int
}

unsafe extern "C" fn wal_trampoline(
    ctx: *mut c_void,
    db: *mut c_void,
    db_name: *const c_char,
    pages: c_int,
) -> c_int {
    if ctx.is_null() {
        return SQLITE_OK;
    }
    let h = &*(ctx as *const GuestHook);
    crate::call_guest8(
        h.guest_fn,
        h.guest_arg as u64,
        db as u64,
        db_name as u64,
        pages as u64,
        0,
        0,
        0,
        0,
    ) as c_int
}

unsafe extern "C" fn collation_needed_trampoline(
    ctx: *mut c_void,
    db: *mut c_void,
    text_rep: c_int,
    name: *const c_void,
) {
    if ctx.is_null() {
        return;
    }
    let h = &*(ctx as *const GuestHook);
    let _ = crate::call_guest8(
        h.guest_fn,
        h.guest_arg as u64,
        db as u64,
        text_rep as u64,
        name as u64,
        0,
        0,
        0,
        0,
    );
}

unsafe extern "C" fn collation_compare_trampoline(
    ctx: *mut c_void,
    len1: c_int,
    s1: *const c_void,
    len2: c_int,
    s2: *const c_void,
) -> c_int {
    if ctx.is_null() {
        return 0;
    }
    let c = &*(ctx as *const GuestCollationCtx);
    crate::call_guest8(
        c.x_compare,
        c.guest_arg as u64,
        len1 as u64,
        s1 as u64,
        len2 as u64,
        s2 as u64,
        0,
        0,
        0,
    ) as c_int
}

unsafe extern "C" fn collation_destroy_trampoline(ctx: *mut c_void) {
    if ctx.is_null() {
        return;
    }
    let boxed = Box::from_raw(ctx as *mut GuestCollationCtx);
    if boxed.x_destroy != 0 {
        let _ = crate::call_guest8(boxed.x_destroy, boxed.guest_arg as u64, 0, 0, 0, 0, 0, 0, 0);
    }
}

unsafe extern "C" fn func_scalar_trampoline(
    ctx: *mut c_void,
    argc: c_int,
    argv: *mut *mut c_void,
) {
    let raw_ud = raw_sqlite3_user_data(ctx);
    if raw_ud.is_null() {
        return;
    }
    let f = &*(raw_ud as *const GuestFuncCtx);
    if f.x_func != 0 {
        let _ = crate::call_guest8(f.x_func, ctx as u64, argc as u64, argv as u64, 0, 0, 0, 0, 0);
    }
}

unsafe extern "C" fn func_step_trampoline(
    ctx: *mut c_void,
    argc: c_int,
    argv: *mut *mut c_void,
) {
    let raw_ud = raw_sqlite3_user_data(ctx);
    if raw_ud.is_null() {
        return;
    }
    let f = &*(raw_ud as *const GuestFuncCtx);
    if f.x_step != 0 {
        let _ = crate::call_guest8(f.x_step, ctx as u64, argc as u64, argv as u64, 0, 0, 0, 0, 0);
    }
}

unsafe extern "C" fn func_final_trampoline(ctx: *mut c_void) {
    let raw_ud = raw_sqlite3_user_data(ctx);
    if raw_ud.is_null() {
        return;
    }
    let f = &*(raw_ud as *const GuestFuncCtx);
    if f.x_final != 0 {
        let _ = crate::call_guest8(f.x_final, ctx as u64, 0, 0, 0, 0, 0, 0, 0);
    }
}

unsafe extern "C" fn func_value_trampoline(ctx: *mut c_void) {
    let raw_ud = raw_sqlite3_user_data(ctx);
    if raw_ud.is_null() {
        return;
    }
    let f = &*(raw_ud as *const GuestFuncCtx);
    if f.x_value != 0 {
        let _ = crate::call_guest8(f.x_value, ctx as u64, 0, 0, 0, 0, 0, 0, 0);
    }
}

unsafe extern "C" fn func_inverse_trampoline(
    ctx: *mut c_void,
    argc: c_int,
    argv: *mut *mut c_void,
) {
    let raw_ud = raw_sqlite3_user_data(ctx);
    if raw_ud.is_null() {
        return;
    }
    let f = &*(raw_ud as *const GuestFuncCtx);
    if f.x_inverse != 0 {
        let _ = crate::call_guest8(
            f.x_inverse,
            ctx as u64,
            argc as u64,
            argv as u64,
            0,
            0,
            0,
            0,
            0,
        );
    }
}

unsafe extern "C" fn func_destroy_trampoline(raw_ud: *mut c_void) {
    if raw_ud.is_null() {
        return;
    }
    let boxed = Box::from_raw(raw_ud as *mut GuestFuncCtx);
    if boxed.x_destroy != 0 {
        let _ = crate::call_guest8(boxed.x_destroy, boxed.guest_arg as u64, 0, 0, 0, 0, 0, 0, 0);
    }
}

unsafe fn raw_sqlite3_user_data(ctx: *mut c_void) -> *mut c_void {
    if let Some(f) = sql_sym!("sqlite3_user_data", unsafe extern "C" fn(*mut c_void) -> *mut c_void)
    {
        f(ctx)
    } else {
        std::ptr::null_mut()
    }
}

// ---------------------------------------------------------------------------
// Float-bridged exports (Win64 XMM ABI exact on aarch64)
// ---------------------------------------------------------------------------

pub(super) unsafe extern "win64" fn sqlite3_bind_double_impl(
    stmt: *mut c_void,
    idx: c_int,
    val: f64,
) -> c_int {
    let Some(f) = sql_sym!(
        "sqlite3_bind_double",
        unsafe extern "C" fn(*mut c_void, c_int, f64) -> c_int
    ) else {
        return SQLITE_ERROR;
    };
    f(stmt, idx, val)
}
crate::win64_bridge!(fn sqlite3_bind_double_impl(*mut c_void, c_int, f64) -> c_int);

pub(super) unsafe extern "win64" fn sqlite3_column_double_impl(stmt: *mut c_void, col: c_int) -> f64 {
    let Some(f) = sql_sym!(
        "sqlite3_column_double",
        unsafe extern "C" fn(*mut c_void, c_int) -> f64
    ) else {
        return 0.0;
    };
    f(stmt, col)
}
crate::win64_bridge!(fn sqlite3_column_double_impl(*mut c_void, c_int) -> f64);

unsafe extern "win64" fn sqlite3_result_double_impl(ctx: *mut c_void, val: f64) {
    if let Some(f) = sql_sym!(
        "sqlite3_result_double",
        unsafe extern "C" fn(*mut c_void, f64)
    ) {
        f(ctx, val);
    }
}
crate::win64_bridge!(fn sqlite3_result_double_impl(*mut c_void, f64) -> ());

unsafe extern "win64" fn sqlite3_value_double_impl(val: *mut c_void) -> f64 {
    let Some(f) = sql_sym!(
        "sqlite3_value_double",
        unsafe extern "C" fn(*mut c_void) -> f64
    ) else {
        return 0.0;
    };
    f(val)
}
crate::win64_bridge!(fn sqlite3_value_double_impl(*mut c_void) -> f64);

pub static EXTRA_EXPORTS: &[crate::Export] = &[
    crate::Export {
        name: "sqlite3_bind_double",
        ptr: crate::Ptr(crate::bridge_entry!(sqlite3_bind_double_impl)),
    },
    crate::Export {
        name: "sqlite3_column_double",
        ptr: crate::Ptr(crate::bridge_entry!(sqlite3_column_double_impl)),
    },
    crate::Export {
        name: "sqlite3_result_double",
        ptr: crate::Ptr(crate::bridge_entry!(sqlite3_result_double_impl)),
    },
    crate::Export {
        name: "sqlite3_value_double",
        ptr: crate::Ptr(crate::bridge_entry!(sqlite3_value_double_impl)),
    },
    crate::Export {
        name: "sqlite3_version",
        ptr: crate::Ptr(SQLITE3_VERSION_DATA.as_ptr() as *const ()),
    },
    crate::Export {
        name: "sqlite3_data_directory",
        ptr: crate::Ptr(&SQLITE3_DATA_DIRECTORY as *const AtomicPtr<c_char> as *const ()),
    },
    crate::Export {
        name: "sqlite3_temp_directory",
        ptr: crate::Ptr(&SQLITE3_TEMP_DIRECTORY as *const AtomicPtr<c_char> as *const ()),
    },
    crate::Export {
        name: "sqlite3_fts3_may_be_corrupt",
        ptr: crate::Ptr(&SQLITE3_FTS3_MAY_BE_CORRUPT as *const AtomicI32 as *const ()),
    },
    crate::Export {
        name: "sqlite3_unsupported_selecttrace",
        ptr: crate::Ptr(std::ptr::addr_of!(sqlite187::SQLITE3_UNSUPPORTED_SELECTTRACE).cast()),
    },
];

// ---------------------------------------------------------------------------
// Core lifecycle, version, open/close, and error APIs
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn sqlite3_libversion() -> *const c_char {
    if let Some(f) = sql_sym!("sqlite3_libversion", unsafe extern "C" fn() -> *const c_char) {
        f()
    } else {
        SQLITE3_VERSION_DATA.as_ptr() as *const c_char
    }
}

pub unsafe extern "win64" fn sqlite3_sourceid() -> *const c_char {
    if let Some(f) = sql_sym!("sqlite3_sourceid", unsafe extern "C" fn() -> *const c_char) {
        f()
    } else {
        b"unknown\0".as_ptr() as *const c_char
    }
}

pub unsafe extern "win64" fn sqlite3_libversion_number() -> c_int {
    if let Some(f) = sql_sym!("sqlite3_libversion_number", unsafe extern "C" fn() -> c_int) {
        f()
    } else {
        3_043_002
    }
}

pub unsafe extern "win64" fn sqlite3_threadsafe() -> c_int {
    if let Some(f) = sql_sym!("sqlite3_threadsafe", unsafe extern "C" fn() -> c_int) {
        f()
    } else {
        1
    }
}

pub unsafe extern "win64" fn sqlite3_compileoption_used(opt_name: *const c_char) -> c_int {
    if opt_name.is_null() {
        return 0;
    }
    let Some(f) = sql_sym!(
        "sqlite3_compileoption_used",
        unsafe extern "C" fn(*const c_char) -> c_int
    ) else {
        return 0;
    };
    f(opt_name)
}

pub unsafe extern "win64" fn sqlite3_compileoption_get(n: c_int) -> *const c_char {
    let Some(f) = sql_sym!(
        "sqlite3_compileoption_get",
        unsafe extern "C" fn(c_int) -> *const c_char
    ) else {
        return std::ptr::null();
    };
    f(n)
}

pub unsafe extern "win64" fn sqlite3_initialize() -> c_int {
    if let Some(f) = sql_sym!("sqlite3_initialize", unsafe extern "C" fn() -> c_int) {
        f()
    } else {
        SQLITE_OK
    }
}

pub unsafe extern "win64" fn sqlite3_shutdown() -> c_int {
    if let Some(f) = sql_sym!("sqlite3_shutdown", unsafe extern "C" fn() -> c_int) {
        let rc = f();
        if rc == SQLITE_OK {
            extensions::reset();
        }
        rc
    } else {
        SQLITE_OK
    }
}

pub unsafe extern "win64" fn sqlite3_os_init() -> c_int {
    if let Some(f) = sql_sym!("sqlite3_os_init", unsafe extern "C" fn() -> c_int) {
        f()
    } else {
        SQLITE_OK
    }
}

pub unsafe extern "win64" fn sqlite3_os_end() -> c_int {
    if let Some(f) = sql_sym!("sqlite3_os_end", unsafe extern "C" fn() -> c_int) {
        f()
    } else {
        SQLITE_OK
    }
}

pub unsafe extern "win64" fn sqlite3_thread_cleanup() {
    if let Some(f) = sql_sym!("sqlite3_thread_cleanup", unsafe extern "C" fn()) {
        f();
    }
}

pub unsafe extern "win64" fn sqlite3_enable_shared_cache(enable: c_int) -> c_int {
    if let Some(f) = sql_sym!(
        "sqlite3_enable_shared_cache",
        unsafe extern "C" fn(c_int) -> c_int
    ) {
        f(enable)
    } else {
        SQLITE_OK
    }
}

// Wine 12.0-rc2 libs/sqlite3/sqlite3.c (SQLite 3.54.1, public domain),
// main.c and malloc.c. Both deprecated interfaces are specified no-ops.
// In particular the old alarm callback is never registered or invoked.
pub unsafe extern "win64" fn sqlite3_global_recover() -> c_int {
    SQLITE_OK
}

pub unsafe extern "win64" fn sqlite3_memory_alarm(
    _callback: usize,
    _context: *mut c_void,
    _threshold: i64,
) -> c_int {
    SQLITE_OK
}

pub unsafe extern "win64" fn sqlite3_auto_extension(entry: usize) -> c_int {
    extensions::register(entry)
}

pub unsafe extern "win64" fn sqlite3_cancel_auto_extension(entry: usize) -> c_int {
    extensions::cancel(entry)
}

pub unsafe extern "win64" fn sqlite3_reset_auto_extension() {
    extensions::reset();
}

pub unsafe extern "win64" fn sqlite3_test_control(op: c_int, arg1: usize, arg2: usize) -> c_int {
    extensions::test_control(op, arg1, arg2)
}

pub unsafe extern "win64" fn sqlite3_open(
    filename: *const c_char,
    pp_db: *mut *mut c_void,
) -> c_int {
    if pp_db.is_null()
        || crate::kernel32::memory::inaccessible(pp_db as usize, size_of::<usize>(), true).is_some()
    {
        return SQLITE_MISUSE;
    }
    std::ptr::write_unaligned(pp_db, std::ptr::null_mut());
    let Some(f) = sql_sym!(
        "sqlite3_open",
        unsafe extern "C" fn(*const c_char, *mut *mut c_void) -> c_int
    ) else {
        return SQLITE_ERROR;
    };
    let raw = if filename.is_null() {
        String::new()
    } else {
        read_ansi_z(filename as *const u8, 64 * 1024)
    };
    if let Some(rc) = vfs::try_open(&raw, SQLITE_OPEN_CREATE | SQLITE_OPEN_READWRITE, std::ptr::null(), false, pp_db) {
        return rc;
    }
    let translated = to_cstring_lossy(&translate_sqlite_path(&raw));
    let mut db: *mut c_void = std::ptr::null_mut();
    let rc = f(translated.as_ptr(), &mut db);
    extensions::finish_open(db, rc, 0, pp_db, None)
}

pub unsafe extern "win64" fn sqlite3_open_v2(
    filename: *const c_char,
    pp_db: *mut *mut c_void,
    flags: c_int,
    vfs: *const c_char,
) -> c_int {
    if pp_db.is_null()
        || crate::kernel32::memory::inaccessible(pp_db as usize, size_of::<usize>(), true).is_some()
    {
        return SQLITE_MISUSE;
    }
    std::ptr::write_unaligned(pp_db, std::ptr::null_mut());
    let Some(f) = sql_sym!(
        "sqlite3_open_v2",
        unsafe extern "C" fn(*const c_char, *mut *mut c_void, c_int, *const c_char) -> c_int
    ) else {
        return SQLITE_ERROR;
    };
    let raw = if filename.is_null() {
        String::new()
    } else {
        read_ansi_z(filename as *const u8, 64 * 1024)
    };
    if let Some(rc) = vfs::try_open(&raw, flags, vfs, false, pp_db) {
        return rc;
    }
    let translated = to_cstring_lossy(&translate_sqlite_path(&raw));
    let mut db: *mut c_void = std::ptr::null_mut();
    let rc = f(translated.as_ptr(), &mut db, flags, vfs);
    extensions::finish_open(db, rc, flags, pp_db, None)
}

pub unsafe extern "win64" fn sqlite3_open16(
    filename: *const c_void,
    pp_db: *mut *mut c_void,
) -> c_int {
    if pp_db.is_null()
        || crate::kernel32::memory::inaccessible(pp_db as usize, size_of::<usize>(), true).is_some()
    {
        return SQLITE_MISUSE;
    }
    std::ptr::write_unaligned(pp_db, std::ptr::null_mut());
    let Some(f) = sql_sym!(
        "sqlite3_open16",
        unsafe extern "C" fn(*const c_void, *mut *mut c_void) -> c_int
    ) else {
        return SQLITE_ERROR;
    };
    let raw = if filename.is_null() {
        String::new()
    } else {
        read_wide_z(filename as *const u16, 64 * 1024)
    };
    if let Some(rc) = vfs::try_open(&raw, SQLITE_OPEN_CREATE | SQLITE_OPEN_READWRITE, std::ptr::null(), true, pp_db) {
        return rc;
    }
    let translated = to_wide_z(&translate_sqlite_path(&raw));
    let mut db: *mut c_void = std::ptr::null_mut();
    let rc = f(translated.as_ptr() as *const c_void, &mut db);
    extensions::finish_open(db, rc, 0, pp_db, None)
}

pub unsafe extern "win64" fn sqlite3_close(db: *mut c_void) -> c_int {
    if vtab::in_callback(db) || vfs::in_callback(db) {
        return SQLITE_BUSY;
    }
    connections().close(db, || {
        let Some(f) = sql_sym!("sqlite3_close", unsafe extern "C" fn(*mut c_void) -> c_int) else {
            return SQLITE_ERROR;
        };
        // When gc_registered is true the native destructor retires the
        // generation. Clean up only the fallback generation we closed.
        let key = db as usize;
        let fallback = db_hooks_map()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&key)
            .filter(|entry| !entry.gc_registered)
            .map(|entry| entry.generation);
        let rc = f(db);
        if rc == SQLITE_OK && fallback.is_some() {
            let mut map = db_hooks_map().lock().unwrap_or_else(|e| e.into_inner());
            if map.get(&key).is_some_and(|entry| {
                !entry.gc_registered && Some(entry.generation) == fallback
            }) {
                map.remove(&key);
            }
        }
        rc
    })
}

pub unsafe extern "win64" fn sqlite3_close_v2(db: *mut c_void) -> c_int {
    if vtab::in_callback(db) || vfs::in_callback(db) {
        return SQLITE_BUSY;
    }
    // `sqlite3_close_v2` returns SQLITE_OK immediately even when unfinalized
    // statements, blobs, or backups keep `db` alive as a zombie connection.
    // Hook contexts stay owned in `db_hooks_map()` until SQLite invokes
    // `db_hooks_destroy_trampoline` upon actual connection destruction.
    connections().close(db, || {
        let Some(f) = sql_sym!("sqlite3_close_v2", unsafe extern "C" fn(*mut c_void) -> c_int) else {
            return SQLITE_ERROR;
        };
        f(db)
    })
}

pub unsafe extern "win64" fn sqlite3_errcode(db: *mut c_void) -> c_int {
    if let Some(value) = connections().error(db, |e, extended| if extended { e.code } else { e.code & 0xff }) {
        return value;
    }
    let Some(f) = sql_sym!("sqlite3_errcode", unsafe extern "C" fn(*mut c_void) -> c_int) else {
        return SQLITE_ERROR;
    };
    f(db)
}

pub unsafe extern "win64" fn sqlite3_extended_errcode(db: *mut c_void) -> c_int {
    if let Some(value) = connections().error(db, |e, _| e.code) {
        return value;
    }
    let Some(f) = sql_sym!(
        "sqlite3_extended_errcode",
        unsafe extern "C" fn(*mut c_void) -> c_int
    ) else {
        return SQLITE_ERROR;
    };
    f(db)
}

pub unsafe extern "win64" fn sqlite3_extended_result_codes(
    db: *mut c_void,
    onoff: c_int,
) -> c_int {
    let Some(f) = sql_sym!(
        "sqlite3_extended_result_codes",
        unsafe extern "C" fn(*mut c_void, c_int) -> c_int
    ) else {
        return SQLITE_ERROR;
    };
    f(db, onoff)
}

pub unsafe extern "win64" fn sqlite3_errmsg(db: *mut c_void) -> *const c_char {
    if let Some(value) = connections().error(db, |e, _| e.message.as_ptr()) {
        return value;
    }
    let Some(f) = sql_sym!(
        "sqlite3_errmsg",
        unsafe extern "C" fn(*mut c_void) -> *const c_char
    ) else {
        return b"sqlite3 unavailable\0".as_ptr() as *const c_char;
    };
    f(db)
}

pub unsafe extern "win64" fn sqlite3_errmsg16(db: *mut c_void) -> *const c_void {
    if let Some(value) = connections().error(db, |e, _| e.wide.as_ptr().cast()) {
        return value;
    }
    let Some(f) = sql_sym!(
        "sqlite3_errmsg16",
        unsafe extern "C" fn(*mut c_void) -> *const c_void
    ) else {
        return std::ptr::null();
    };
    f(db)
}

pub unsafe extern "win64" fn sqlite3_errstr(code: c_int) -> *const c_char {
    let Some(f) = sql_sym!(
        "sqlite3_errstr",
        unsafe extern "C" fn(c_int) -> *const c_char
    ) else {
        return b"unknown error\0".as_ptr() as *const c_char;
    };
    f(code)
}

pub unsafe extern "win64" fn sqlite3_error_offset(db: *mut c_void) -> c_int {
    if let Some(f) = sql_sym!(
        "sqlite3_error_offset",
        unsafe extern "C" fn(*mut c_void) -> c_int
    ) {
        f(db)
    } else {
        -1
    }
}

pub unsafe extern "win64" fn sqlite3_system_errno(db: *mut c_void) -> c_int {
    if let Some(f) = sql_sym!(
        "sqlite3_system_errno",
        unsafe extern "C" fn(*mut c_void) -> c_int
    ) {
        f(db)
    } else {
        0
    }
}

// ---------------------------------------------------------------------------
// Statement prepare, step, finalize, reset, exec, and get_table
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn sqlite3_prepare(
    db: *mut c_void,
    z_sql: *const c_char,
    n_byte: c_int,
    pp_stmt: *mut *mut c_void,
    pz_tail: *mut *const c_char,
) -> c_int {
    prepare::Parser::Basic(sql_sym!("sqlite3_prepare", prepare::Basic<c_char>))
        .run(db, SQLITE_UTF8, z_sql, n_byte, pp_stmt, pz_tail)
}

pub unsafe extern "win64" fn sqlite3_prepare_v2(
    db: *mut c_void,
    z_sql: *const c_char,
    n_byte: c_int,
    pp_stmt: *mut *mut c_void,
    pz_tail: *mut *const c_char,
) -> c_int {
    prepare::Parser::Basic(sql_sym!("sqlite3_prepare_v2", prepare::Basic<c_char>))
        .run(db, SQLITE_UTF8, z_sql, n_byte, pp_stmt, pz_tail)
}

pub unsafe extern "win64" fn sqlite3_prepare_v3(
    db: *mut c_void,
    z_sql: *const c_char,
    n_byte: c_int,
    prep_flags: u32,
    pp_stmt: *mut *mut c_void,
    pz_tail: *mut *const c_char,
) -> c_int {
    if prep_flags == 0 {
        return sqlite3_prepare_v2(db, z_sql, n_byte, pp_stmt, pz_tail);
    }
    prepare::Parser::Flagged(sql_sym!("sqlite3_prepare_v3", prepare::Flagged<c_char>), prep_flags)
        .run(db, SQLITE_UTF8, z_sql, n_byte, pp_stmt, pz_tail)
}

pub unsafe extern "win64" fn sqlite3_prepare16(
    db: *mut c_void,
    z_sql: *const c_void,
    n_byte: c_int,
    pp_stmt: *mut *mut c_void,
    pz_tail: *mut *const c_void,
) -> c_int {
    prepare::Parser::Basic(sql_sym!("sqlite3_prepare16", prepare::Basic<c_void>))
        .run(db, SQLITE_UTF16, z_sql, n_byte, pp_stmt, pz_tail)
}

pub unsafe extern "win64" fn sqlite3_prepare16_v2(
    db: *mut c_void,
    z_sql: *const c_void,
    n_byte: c_int,
    pp_stmt: *mut *mut c_void,
    pz_tail: *mut *const c_void,
) -> c_int {
    prepare::Parser::Basic(sql_sym!("sqlite3_prepare16_v2", prepare::Basic<c_void>))
        .run(db, SQLITE_UTF16, z_sql, n_byte, pp_stmt, pz_tail)
}

pub unsafe extern "win64" fn sqlite3_prepare16_v3(
    db: *mut c_void,
    z_sql: *const c_void,
    n_byte: c_int,
    prep_flags: u32,
    pp_stmt: *mut *mut c_void,
    pz_tail: *mut *const c_void,
) -> c_int {
    if prep_flags == 0 {
        return sqlite3_prepare16_v2(db, z_sql, n_byte, pp_stmt, pz_tail);
    }
    prepare::Parser::Flagged(sql_sym!("sqlite3_prepare16_v3", prepare::Flagged<c_void>), prep_flags)
        .run(db, SQLITE_UTF16, z_sql, n_byte, pp_stmt, pz_tail)
}

pub unsafe extern "win64" fn sqlite3_step(stmt: *mut c_void) -> c_int {
    let Some(f) = sql_sym!("sqlite3_step", unsafe extern "C" fn(*mut c_void) -> c_int) else {
        return SQLITE_ERROR;
    };
    f(stmt)
}

pub unsafe extern "win64" fn sqlite3_finalize(stmt: *mut c_void) -> c_int {
    let Some(f) = sql_sym!("sqlite3_finalize", unsafe extern "C" fn(*mut c_void) -> c_int) else {
        return SQLITE_OK;
    };
    f(stmt)
}

pub unsafe extern "win64" fn sqlite3_reset(stmt: *mut c_void) -> c_int {
    let Some(f) = sql_sym!("sqlite3_reset", unsafe extern "C" fn(*mut c_void) -> c_int) else {
        return SQLITE_ERROR;
    };
    f(stmt)
}

pub unsafe extern "win64" fn sqlite3_clear_bindings(stmt: *mut c_void) -> c_int {
    let Some(f) = sql_sym!(
        "sqlite3_clear_bindings",
        unsafe extern "C" fn(*mut c_void) -> c_int
    ) else {
        return SQLITE_ERROR;
    };
    f(stmt)
}

pub unsafe extern "win64" fn sqlite3_exec(
    db: *mut c_void,
    sql: *const c_char,
    callback: usize,
    arg: *mut c_void,
    errmsg: *mut *mut c_char,
) -> c_int {
    if !errmsg.is_null() {
        std::ptr::write_unaligned(errmsg, std::ptr::null_mut());
    }
    if db.is_null() {
        return SQLITE_MISUSE;
    }
    if sql.is_null() {
        return SQLITE_OK;
    }

    let mut cur = sql;
    loop {
        while std::ptr::read_unaligned(cur as *const u8) != 0
            && (std::ptr::read_unaligned(cur as *const u8) as char).is_ascii_whitespace()
        {
            cur = cur.add(1);
        }
        if std::ptr::read_unaligned(cur as *const u8) == 0 {
            break;
        }
        let mut stmt: *mut c_void = std::ptr::null_mut();
        let mut tail: *const c_char = std::ptr::null();
        let rc = sqlite3_prepare_v2(db, cur, -1, &mut stmt, &mut tail);
        if rc != SQLITE_OK {
            if !errmsg.is_null() {
                let msg_ptr = sqlite3_errmsg(db);
                let msg = if msg_ptr.is_null() {
                    String::from("SQL error")
                } else {
                    CStr::from_ptr(msg_ptr).to_string_lossy().into_owned()
                };
                std::ptr::write_unaligned(errmsg, alloc_sqlite_cstring(&msg));
            }
            return rc;
        }
        if !stmt.is_null() {
            let ncol = sqlite3_column_count(stmt);
            let mut aborted = false;
            let mut step_rc;
            loop {
                step_rc = sqlite3_step(stmt);
                if step_rc == SQLITE_ROW {
                    if callback != 0 {
                        let n = ncol.max(0) as usize;
                        let mut vals: Vec<*const c_char> = Vec::with_capacity(n);
                        let mut cols: Vec<*const c_char> = Vec::with_capacity(n);
                        for i in 0..ncol {
                            vals.push(sqlite3_column_text(stmt, i) as *const c_char);
                            cols.push(sqlite3_column_name(stmt, i));
                        }
                        let cb_ret = crate::call_guest8(
                            callback,
                            arg as u64,
                            ncol as u64,
                            vals.as_mut_ptr() as u64,
                            cols.as_mut_ptr() as u64,
                            0,
                            0,
                            0,
                            0,
                        ) as c_int;
                        if cb_ret != 0 {
                            aborted = true;
                            break;
                        }
                    }
                } else {
                    break;
                }
            }
            let fin_rc = sqlite3_finalize(stmt);
            if aborted {
                if !errmsg.is_null() {
                    std::ptr::write_unaligned(errmsg, alloc_sqlite_cstring("query aborted"));
                }
                return SQLITE_ABORT;
            }
            let final_err = if step_rc != SQLITE_DONE && step_rc != SQLITE_OK {
                step_rc
            } else {
                fin_rc
            };
            if final_err != SQLITE_OK {
                if !errmsg.is_null() {
                    let msg_ptr = sqlite3_errmsg(db);
                    let msg = if msg_ptr.is_null() {
                        String::from("SQL error")
                    } else {
                        CStr::from_ptr(msg_ptr).to_string_lossy().into_owned()
                    };
                    std::ptr::write_unaligned(errmsg, alloc_sqlite_cstring(&msg));
                }
                return final_err;
            }
        }
        if tail.is_null() || tail == cur {
            break;
        }
        cur = tail;
    }
    SQLITE_OK
}

pub unsafe extern "win64" fn sqlite3_get_table(
    db: *mut c_void,
    z_sql: *const c_char,
    paz_result: *mut *mut *mut c_char,
    pn_row: *mut c_int,
    pn_column: *mut c_int,
    pz_errmsg: *mut *mut c_char,
) -> c_int {
    let _lease = match connections().registration(db) {
        Ok(lease) => lease,
        Err(rc) => return rc,
    };
    let Some(f) = sql_sym!(
        "sqlite3_get_table",
        unsafe extern "C" fn(
            *mut c_void,
            *const c_char,
            *mut *mut *mut c_char,
            *mut c_int,
            *mut c_int,
            *mut *mut c_char,
        ) -> c_int
    ) else {
        return SQLITE_ERROR;
    };
    let mut res: *mut *mut c_char = std::ptr::null_mut();
    let mut nrow: c_int = 0;
    let mut ncol: c_int = 0;
    let mut err: *mut c_char = std::ptr::null_mut();
    let rc = f(
        db,
        z_sql,
        if paz_result.is_null() { std::ptr::null_mut() } else { &mut res },
        if pn_row.is_null() { std::ptr::null_mut() } else { &mut nrow },
        if pn_column.is_null() { std::ptr::null_mut() } else { &mut ncol },
        if pz_errmsg.is_null() { std::ptr::null_mut() } else { &mut err },
    );
    if !paz_result.is_null() {
        std::ptr::write_unaligned(paz_result, res);
    }
    if !pn_row.is_null() {
        std::ptr::write_unaligned(pn_row, nrow);
    }
    if !pn_column.is_null() {
        std::ptr::write_unaligned(pn_column, ncol);
    }
    if !pz_errmsg.is_null() {
        std::ptr::write_unaligned(pz_errmsg, allocations::returned_string(err));
    }
    rc
}

pub unsafe extern "win64" fn sqlite3_free_table(result: *mut *mut c_char) {
    if let Some(f) = sql_sym!(
        "sqlite3_free_table",
        unsafe extern "C" fn(*mut *mut c_char)
    ) {
        f(result);
    }
}

// ---------------------------------------------------------------------------
// Parameter binding APIs
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn sqlite3_bind_int(
    stmt: *mut c_void,
    idx: c_int,
    val: c_int,
) -> c_int {
    let Some(f) = sql_sym!(
        "sqlite3_bind_int",
        unsafe extern "C" fn(*mut c_void, c_int, c_int) -> c_int
    ) else {
        return SQLITE_ERROR;
    };
    f(stmt, idx, val)
}

pub unsafe extern "win64" fn sqlite3_bind_int64(
    stmt: *mut c_void,
    idx: c_int,
    val: i64,
) -> c_int {
    let Some(f) = sql_sym!(
        "sqlite3_bind_int64",
        unsafe extern "C" fn(*mut c_void, c_int, i64) -> c_int
    ) else {
        return SQLITE_ERROR;
    };
    f(stmt, idx, val)
}

pub unsafe extern "win64" fn sqlite3_bind_null(stmt: *mut c_void, idx: c_int) -> c_int {
    let Some(f) = sql_sym!(
        "sqlite3_bind_null",
        unsafe extern "C" fn(*mut c_void, c_int) -> c_int
    ) else {
        return SQLITE_ERROR;
    };
    f(stmt, idx)
}

pub unsafe extern "win64" fn sqlite3_bind_text(
    stmt: *mut c_void,
    idx: c_int,
    val: *const c_char,
    n_bytes: c_int,
    destructor: usize,
) -> c_int {
    values::bind(stmt, idx, val.cast(), n_bytes.into(), SQLITE_UTF8, destructor)
}

pub unsafe extern "win64" fn sqlite3_bind_text16(
    stmt: *mut c_void,
    idx: c_int,
    val: *const c_void,
    n_bytes: c_int,
    destructor: usize,
) -> c_int {
    values::bind(stmt, idx, val, n_bytes.into(), SQLITE_UTF16, destructor)
}

pub unsafe extern "win64" fn sqlite3_bind_text64(
    stmt: *mut c_void,
    idx: c_int,
    val: *const c_char,
    n_bytes: u64,
    destructor: usize,
    encoding: u8,
) -> c_int {
    values::bind(stmt, idx, val.cast(), values::Length::Bytes(n_bytes), encoding as c_int, destructor)
}

pub unsafe extern "win64" fn sqlite3_bind_blob(
    stmt: *mut c_void,
    idx: c_int,
    val: *const c_void,
    n_bytes: c_int,
    destructor: usize,
) -> c_int {
    values::bind(stmt, idx, val, n_bytes.into(), values::BLOB, destructor)
}

pub unsafe extern "win64" fn sqlite3_bind_blob64(
    stmt: *mut c_void,
    idx: c_int,
    val: *const c_void,
    n_bytes: u64,
    destructor: usize,
) -> c_int {
    values::bind(stmt, idx, val, values::Length::Bytes(n_bytes), values::BLOB, destructor)
}

pub unsafe extern "win64" fn sqlite3_bind_zeroblob(
    stmt: *mut c_void,
    idx: c_int,
    n: c_int,
) -> c_int {
    let Some(f) = sql_sym!(
        "sqlite3_bind_zeroblob",
        unsafe extern "C" fn(*mut c_void, c_int, c_int) -> c_int
    ) else {
        return SQLITE_ERROR;
    };
    f(stmt, idx, n)
}

pub unsafe extern "win64" fn sqlite3_bind_zeroblob64(
    stmt: *mut c_void,
    idx: c_int,
    n: u64,
) -> c_int {
    if let Some(f) = sql_sym!(
        "sqlite3_bind_zeroblob64",
        unsafe extern "C" fn(*mut c_void, c_int, u64) -> c_int
    ) {
        f(stmt, idx, n)
    } else {
        if !mapped_sqlite_handle(stmt) {
            return SQLITE_MISUSE;
        }
        let limit = sqlite3_limit(sqlite3_db_handle(stmt), 0, -1);
        if limit < 0 {
            return SQLITE_ERROR;
        }
        if n > limit as u64 {
            return SQLITE_TOOBIG;
        }
        sqlite3_bind_zeroblob(stmt, idx, n as c_int)
    }
}

pub unsafe extern "win64" fn sqlite3_bind_value(
    stmt: *mut c_void,
    idx: c_int,
    val: *const c_void,
) -> c_int {
    let Some(f) = sql_sym!(
        "sqlite3_bind_value",
        unsafe extern "C" fn(*mut c_void, c_int, *const c_void) -> c_int
    ) else {
        return SQLITE_ERROR;
    };
    f(stmt, idx, val)
}

// SQLite's own typed pointer values can contain native callback tables
// (notably the private R*Tree MATCH object). Use a separate namespace for
// guest-to-guest values. Once handed over, SQLite calls the destructor on
// failed binds, replacement, reset followed by finalization and close_v2.
const GUEST_POINTER_TYPE: &CStr = c"win64.sqlite3.guest-pointer";

struct GuestPointer {
    pointer: *mut c_void,
    name: CString,
    destructor: usize,
}

impl GuestPointer {
    unsafe fn create(
        pointer: *mut c_void,
        name: *const c_char,
        destructor: usize,
    ) -> Option<*mut Self> {
        if destructor != 0 && !callable(destructor) {
            return None;
        }
        if !readable_sqlite_text(name) {
            if destructor != 0 {
                crate::call_guest8(destructor, pointer as u64, 0, 0, 0, 0, 0, 0, 0);
            }
            return None;
        }
        Some(Box::into_raw(Box::new(Self {
            pointer,
            name: CStr::from_ptr(name).to_owned(),
            destructor,
        })))
    }

    unsafe extern "C" fn destroy(raw: *mut Self) {
        let owner = Box::from_raw(raw);
        if owner.destructor != 0 {
            crate::call_guest8(owner.destructor, owner.pointer as u64, 0, 0, 0, 0, 0, 0, 0);
        }
    }
}

pub unsafe extern "win64" fn sqlite3_bind_pointer(
    stmt: *mut c_void,
    idx: c_int,
    ptr: *mut c_void,
    type_name: *const c_char,
    destructor: usize,
) -> c_int {
    let Some(owner) = GuestPointer::create(ptr, type_name, destructor) else {
        return SQLITE_MISUSE;
    };
    let Some(bind) = sql_sym!(
        "sqlite3_bind_pointer",
        unsafe extern "C" fn(
            *mut c_void,
            c_int,
            *mut GuestPointer,
            *const c_char,
            unsafe extern "C" fn(*mut GuestPointer),
        ) -> c_int
    ) else {
        GuestPointer::destroy(owner);
        return SQLITE_ERROR;
    };
    if !mapped_sqlite_handle(stmt) {
        GuestPointer::destroy(owner);
        return SQLITE_MISUSE;
    }
    bind(
        stmt,
        idx,
        owner,
        GUEST_POINTER_TYPE.as_ptr(),
        GuestPointer::destroy,
    )
}

pub unsafe extern "win64" fn sqlite3_bind_parameter_count(stmt: *mut c_void) -> c_int {
    let Some(f) = sql_sym!(
        "sqlite3_bind_parameter_count",
        unsafe extern "C" fn(*mut c_void) -> c_int
    ) else {
        return 0;
    };
    f(stmt)
}

pub unsafe extern "win64" fn sqlite3_bind_parameter_name(
    stmt: *mut c_void,
    idx: c_int,
) -> *const c_char {
    let Some(f) = sql_sym!(
        "sqlite3_bind_parameter_name",
        unsafe extern "C" fn(*mut c_void, c_int) -> *const c_char
    ) else {
        return std::ptr::null();
    };
    f(stmt, idx)
}

pub unsafe extern "win64" fn sqlite3_bind_parameter_index(
    stmt: *mut c_void,
    name: *const c_char,
) -> c_int {
    let Some(f) = sql_sym!(
        "sqlite3_bind_parameter_index",
        unsafe extern "C" fn(*mut c_void, *const c_char) -> c_int
    ) else {
        return 0;
    };
    f(stmt, name)
}

pub unsafe extern "win64" fn sqlite3_transfer_bindings(
    from_stmt: *mut c_void,
    to_stmt: *mut c_void,
) -> c_int {
    if let Some(f) = sql_sym!(
        "sqlite3_transfer_bindings",
        unsafe extern "C" fn(*mut c_void, *mut c_void) -> c_int
    ) {
        f(from_stmt, to_stmt)
    } else {
        SQLITE_ERROR
    }
}

// ---------------------------------------------------------------------------
// Column accessors
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn sqlite3_column_count(stmt: *mut c_void) -> c_int {
    let Some(f) = sql_sym!(
        "sqlite3_column_count",
        unsafe extern "C" fn(*mut c_void) -> c_int
    ) else {
        return 0;
    };
    f(stmt)
}

pub unsafe extern "win64" fn sqlite3_data_count(stmt: *mut c_void) -> c_int {
    let Some(f) = sql_sym!(
        "sqlite3_data_count",
        unsafe extern "C" fn(*mut c_void) -> c_int
    ) else {
        return 0;
    };
    f(stmt)
}

pub unsafe extern "win64" fn sqlite3_column_name(
    stmt: *mut c_void,
    col: c_int,
) -> *const c_char {
    let Some(f) = sql_sym!(
        "sqlite3_column_name",
        unsafe extern "C" fn(*mut c_void, c_int) -> *const c_char
    ) else {
        return std::ptr::null();
    };
    f(stmt, col)
}

pub unsafe extern "win64" fn sqlite3_column_name16(
    stmt: *mut c_void,
    col: c_int,
) -> *const c_void {
    let Some(f) = sql_sym!(
        "sqlite3_column_name16",
        unsafe extern "C" fn(*mut c_void, c_int) -> *const c_void
    ) else {
        return std::ptr::null();
    };
    f(stmt, col)
}

pub unsafe extern "win64" fn sqlite3_column_decltype(
    stmt: *mut c_void,
    col: c_int,
) -> *const c_char {
    let Some(f) = sql_sym!(
        "sqlite3_column_decltype",
        unsafe extern "C" fn(*mut c_void, c_int) -> *const c_char
    ) else {
        return std::ptr::null();
    };
    f(stmt, col)
}

pub unsafe extern "win64" fn sqlite3_column_decltype16(
    stmt: *mut c_void,
    col: c_int,
) -> *const c_void {
    let Some(f) = sql_sym!(
        "sqlite3_column_decltype16",
        unsafe extern "C" fn(*mut c_void, c_int) -> *const c_void
    ) else {
        return std::ptr::null();
    };
    f(stmt, col)
}

pub unsafe extern "win64" fn sqlite3_column_database_name(
    stmt: *mut c_void,
    col: c_int,
) -> *const c_char {
    let Some(f) = sql_sym!(
        "sqlite3_column_database_name",
        unsafe extern "C" fn(*mut c_void, c_int) -> *const c_char
    ) else {
        return std::ptr::null();
    };
    f(stmt, col)
}

pub unsafe extern "win64" fn sqlite3_column_database_name16(
    stmt: *mut c_void,
    col: c_int,
) -> *const c_void {
    let Some(f) = sql_sym!(
        "sqlite3_column_database_name16",
        unsafe extern "C" fn(*mut c_void, c_int) -> *const c_void
    ) else {
        return std::ptr::null();
    };
    f(stmt, col)
}

pub unsafe extern "win64" fn sqlite3_column_table_name(
    stmt: *mut c_void,
    col: c_int,
) -> *const c_char {
    let Some(f) = sql_sym!(
        "sqlite3_column_table_name",
        unsafe extern "C" fn(*mut c_void, c_int) -> *const c_char
    ) else {
        return std::ptr::null();
    };
    f(stmt, col)
}

pub unsafe extern "win64" fn sqlite3_column_table_name16(
    stmt: *mut c_void,
    col: c_int,
) -> *const c_void {
    let Some(f) = sql_sym!(
        "sqlite3_column_table_name16",
        unsafe extern "C" fn(*mut c_void, c_int) -> *const c_void
    ) else {
        return std::ptr::null();
    };
    f(stmt, col)
}

pub unsafe extern "win64" fn sqlite3_column_origin_name(
    stmt: *mut c_void,
    col: c_int,
) -> *const c_char {
    let Some(f) = sql_sym!(
        "sqlite3_column_origin_name",
        unsafe extern "C" fn(*mut c_void, c_int) -> *const c_char
    ) else {
        return std::ptr::null();
    };
    f(stmt, col)
}

pub unsafe extern "win64" fn sqlite3_column_origin_name16(
    stmt: *mut c_void,
    col: c_int,
) -> *const c_void {
    let Some(f) = sql_sym!(
        "sqlite3_column_origin_name16",
        unsafe extern "C" fn(*mut c_void, c_int) -> *const c_void
    ) else {
        return std::ptr::null();
    };
    f(stmt, col)
}

pub unsafe extern "win64" fn sqlite3_column_type(stmt: *mut c_void, col: c_int) -> c_int {
    let Some(f) = sql_sym!(
        "sqlite3_column_type",
        unsafe extern "C" fn(*mut c_void, c_int) -> c_int
    ) else {
        return SQLITE_NULL;
    };
    f(stmt, col)
}

pub unsafe extern "win64" fn sqlite3_column_int(stmt: *mut c_void, col: c_int) -> c_int {
    let Some(f) = sql_sym!(
        "sqlite3_column_int",
        unsafe extern "C" fn(*mut c_void, c_int) -> c_int
    ) else {
        return 0;
    };
    f(stmt, col)
}

pub unsafe extern "win64" fn sqlite3_column_int64(stmt: *mut c_void, col: c_int) -> i64 {
    let Some(f) = sql_sym!(
        "sqlite3_column_int64",
        unsafe extern "C" fn(*mut c_void, c_int) -> i64
    ) else {
        return 0;
    };
    f(stmt, col)
}

pub unsafe extern "win64" fn sqlite3_column_text(stmt: *mut c_void, col: c_int) -> *const u8 {
    let Some(f) = sql_sym!(
        "sqlite3_column_text",
        unsafe extern "C" fn(*mut c_void, c_int) -> *const u8
    ) else {
        return std::ptr::null();
    };
    f(stmt, col)
}

pub unsafe extern "win64" fn sqlite3_column_text16(
    stmt: *mut c_void,
    col: c_int,
) -> *const c_void {
    let Some(f) = sql_sym!(
        "sqlite3_column_text16",
        unsafe extern "C" fn(*mut c_void, c_int) -> *const c_void
    ) else {
        return std::ptr::null();
    };
    f(stmt, col)
}

pub unsafe extern "win64" fn sqlite3_column_blob(stmt: *mut c_void, col: c_int) -> *const c_void {
    let Some(f) = sql_sym!(
        "sqlite3_column_blob",
        unsafe extern "C" fn(*mut c_void, c_int) -> *const c_void
    ) else {
        return std::ptr::null();
    };
    f(stmt, col)
}

pub unsafe extern "win64" fn sqlite3_column_bytes(stmt: *mut c_void, col: c_int) -> c_int {
    let Some(f) = sql_sym!(
        "sqlite3_column_bytes",
        unsafe extern "C" fn(*mut c_void, c_int) -> c_int
    ) else {
        return 0;
    };
    f(stmt, col)
}

pub unsafe extern "win64" fn sqlite3_column_bytes16(stmt: *mut c_void, col: c_int) -> c_int {
    let Some(f) = sql_sym!(
        "sqlite3_column_bytes16",
        unsafe extern "C" fn(*mut c_void, c_int) -> c_int
    ) else {
        return 0;
    };
    f(stmt, col)
}

pub unsafe extern "win64" fn sqlite3_column_value(stmt: *mut c_void, col: c_int) -> *mut c_void {
    let Some(f) = sql_sym!(
        "sqlite3_column_value",
        unsafe extern "C" fn(*mut c_void, c_int) -> *mut c_void
    ) else {
        return std::ptr::null_mut();
    };
    f(stmt, col)
}

// ---------------------------------------------------------------------------
// Connection metadata, transactions, limits, and statement inspection
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn sqlite3_changes(db: *mut c_void) -> c_int {
    let Some(f) = sql_sym!("sqlite3_changes", unsafe extern "C" fn(*mut c_void) -> c_int) else {
        return 0;
    };
    f(db)
}

pub unsafe extern "win64" fn sqlite3_changes64(db: *mut c_void) -> i64 {
    if let Some(f) = sql_sym!("sqlite3_changes64", unsafe extern "C" fn(*mut c_void) -> i64) {
        f(db)
    } else {
        sqlite3_changes(db) as i64
    }
}

pub unsafe extern "win64" fn sqlite3_total_changes(db: *mut c_void) -> c_int {
    let Some(f) = sql_sym!(
        "sqlite3_total_changes",
        unsafe extern "C" fn(*mut c_void) -> c_int
    ) else {
        return 0;
    };
    f(db)
}

pub unsafe extern "win64" fn sqlite3_total_changes64(db: *mut c_void) -> i64 {
    if let Some(f) = sql_sym!(
        "sqlite3_total_changes64",
        unsafe extern "C" fn(*mut c_void) -> i64
    ) {
        f(db)
    } else {
        sqlite3_total_changes(db) as i64
    }
}

pub unsafe extern "win64" fn sqlite3_last_insert_rowid(db: *mut c_void) -> i64 {
    let Some(f) = sql_sym!(
        "sqlite3_last_insert_rowid",
        unsafe extern "C" fn(*mut c_void) -> i64
    ) else {
        return 0;
    };
    f(db)
}

pub unsafe extern "win64" fn sqlite3_set_last_insert_rowid(db: *mut c_void, rowid: i64) {
    if let Some(f) = sql_sym!(
        "sqlite3_set_last_insert_rowid",
        unsafe extern "C" fn(*mut c_void, i64)
    ) {
        f(db, rowid);
    }
}

pub unsafe extern "win64" fn sqlite3_get_autocommit(db: *mut c_void) -> c_int {
    let Some(f) = sql_sym!(
        "sqlite3_get_autocommit",
        unsafe extern "C" fn(*mut c_void) -> c_int
    ) else {
        return 1;
    };
    f(db)
}

pub unsafe extern "win64" fn sqlite3_txn_state(db: *mut c_void, schema: *const c_char) -> c_int {
    if let Some(f) = sql_sym!(
        "sqlite3_txn_state",
        unsafe extern "C" fn(*mut c_void, *const c_char) -> c_int
    ) {
        f(db, schema)
    } else {
        -1
    }
}

pub unsafe extern "win64" fn sqlite3_busy_timeout(db: *mut c_void, ms: c_int) -> c_int {
    let Some(f) = sql_sym!(
        "sqlite3_busy_timeout",
        unsafe extern "C" fn(*mut c_void, c_int) -> c_int
    ) else {
        return SQLITE_ERROR;
    };
    let rc = f(db, ms);
    if rc == SQLITE_OK && !db.is_null() {
        let mut map = db_hooks_map().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = map.get_mut(&(db as usize)) {
            entry.busy = None;
        }
    }
    rc
}

pub unsafe extern "win64" fn sqlite3_interrupt(db: *mut c_void) {
    if let Some(f) = sql_sym!("sqlite3_interrupt", unsafe extern "C" fn(*mut c_void)) {
        f(db);
    }
}

pub unsafe extern "win64" fn sqlite3_is_interrupted(db: *mut c_void) -> c_int {
    if let Some(f) = sql_sym!(
        "sqlite3_is_interrupted",
        unsafe extern "C" fn(*mut c_void) -> c_int
    ) {
        f(db)
    } else {
        0
    }
}

pub unsafe extern "win64" fn sqlite3_complete(sql: *const c_char) -> c_int {
    let Some(f) = sql_sym!("sqlite3_complete", unsafe extern "C" fn(*const c_char) -> c_int) else {
        return 0;
    };
    f(sql)
}

pub unsafe extern "win64" fn sqlite3_complete16(sql: *const c_void) -> c_int {
    if sql.is_null() {
        return 0;
    }
    let Some(f) = sql_sym!(
        "sqlite3_complete16",
        unsafe extern "C" fn(*const c_void) -> c_int
    ) else {
        return 0;
    };
    let aligned = copy_aligned_u16_z(sql as *const u16);
    f(aligned.as_ptr() as *const c_void)
}

pub unsafe extern "win64" fn sqlite3_db_handle(stmt: *mut c_void) -> *mut c_void {
    let Some(f) = sql_sym!(
        "sqlite3_db_handle",
        unsafe extern "C" fn(*mut c_void) -> *mut c_void
    ) else {
        return std::ptr::null_mut();
    };
    f(stmt)
}

pub unsafe extern "win64" fn sqlite3_db_filename(
    db: *mut c_void,
    db_name: *const c_char,
) -> *const c_char {
    let Some(f) = sql_sym!(
        "sqlite3_db_filename",
        unsafe extern "C" fn(*mut c_void, *const c_char) -> *const c_char
    ) else {
        return std::ptr::null();
    };
    f(db, db_name)
}

pub unsafe extern "win64" fn sqlite3_db_readonly(
    db: *mut c_void,
    db_name: *const c_char,
) -> c_int {
    let Some(f) = sql_sym!(
        "sqlite3_db_readonly",
        unsafe extern "C" fn(*mut c_void, *const c_char) -> c_int
    ) else {
        return -1;
    };
    f(db, db_name)
}

pub unsafe extern "win64" fn sqlite3_db_name(db: *mut c_void, n: c_int) -> *const c_char {
    if let Some(f) = sql_sym!(
        "sqlite3_db_name",
        unsafe extern "C" fn(*mut c_void, c_int) -> *const c_char
    ) {
        f(db, n)
    } else {
        std::ptr::null()
    }
}

pub unsafe extern "win64" fn sqlite3_db_release_memory(db: *mut c_void) -> c_int {
    let Some(f) = sql_sym!(
        "sqlite3_db_release_memory",
        unsafe extern "C" fn(*mut c_void) -> c_int
    ) else {
        return SQLITE_OK;
    };
    f(db)
}

pub unsafe extern "win64" fn sqlite3_db_cacheflush(db: *mut c_void) -> c_int {
    if let Some(f) = sql_sym!(
        "sqlite3_db_cacheflush",
        unsafe extern "C" fn(*mut c_void) -> c_int
    ) {
        f(db)
    } else {
        SQLITE_OK
    }
}

pub unsafe extern "win64" fn sqlite3_db_mutex(db: *mut c_void) -> *mut c_void {
    let Some(f) = sql_sym!(
        "sqlite3_db_mutex",
        unsafe extern "C" fn(*mut c_void) -> *mut c_void
    ) else {
        return std::ptr::null_mut();
    };
    f(db)
}

pub unsafe extern "win64" fn sqlite3_limit(
    db: *mut c_void,
    id: c_int,
    new_val: c_int,
) -> c_int {
    let Some(f) = sql_sym!(
        "sqlite3_limit",
        unsafe extern "C" fn(*mut c_void, c_int, c_int) -> c_int
    ) else {
        return -1;
    };
    f(db, id, new_val)
}

pub unsafe extern "win64" fn sqlite3_next_stmt(
    db: *mut c_void,
    stmt: *mut c_void,
) -> *mut c_void {
    let Some(f) = sql_sym!(
        "sqlite3_next_stmt",
        unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void
    ) else {
        return std::ptr::null_mut();
    };
    f(db, stmt)
}

pub unsafe extern "win64" fn sqlite3_sql(stmt: *mut c_void) -> *const c_char {
    let Some(f) = sql_sym!(
        "sqlite3_sql",
        unsafe extern "C" fn(*mut c_void) -> *const c_char
    ) else {
        return std::ptr::null();
    };
    f(stmt)
}

pub unsafe extern "win64" fn sqlite3_expanded_sql(stmt: *mut c_void) -> *mut c_char {
    let Some(f) = sql_sym!(
        "sqlite3_expanded_sql",
        unsafe extern "C" fn(*mut c_void) -> *mut c_char
    ) else {
        return std::ptr::null_mut();
    };
    allocations::returned_string(f(stmt))
}

pub unsafe extern "win64" fn sqlite3_stmt_readonly(stmt: *mut c_void) -> c_int {
    let Some(f) = sql_sym!(
        "sqlite3_stmt_readonly",
        unsafe extern "C" fn(*mut c_void) -> c_int
    ) else {
        return 0;
    };
    f(stmt)
}

pub unsafe extern "win64" fn sqlite3_stmt_busy(stmt: *mut c_void) -> c_int {
    let Some(f) = sql_sym!(
        "sqlite3_stmt_busy",
        unsafe extern "C" fn(*mut c_void) -> c_int
    ) else {
        return 0;
    };
    f(stmt)
}

pub unsafe extern "win64" fn sqlite3_stmt_isexplain(stmt: *mut c_void) -> c_int {
    if let Some(f) = sql_sym!(
        "sqlite3_stmt_isexplain",
        unsafe extern "C" fn(*mut c_void) -> c_int
    ) {
        f(stmt)
    } else {
        0
    }
}

pub unsafe extern "win64" fn sqlite3_stmt_explain(stmt: *mut c_void, mode: c_int) -> c_int {
    if let Some(f) = sql_sym!(
        "sqlite3_stmt_explain",
        unsafe extern "C" fn(*mut c_void, c_int) -> c_int
    ) {
        f(stmt, mode)
    } else {
        SQLITE_ERROR
    }
}

pub unsafe extern "win64" fn sqlite3_stmt_status(
    stmt: *mut c_void,
    op: c_int,
    reset_flag: c_int,
) -> c_int {
    let Some(f) = sql_sym!(
        "sqlite3_stmt_status",
        unsafe extern "C" fn(*mut c_void, c_int, c_int) -> c_int
    ) else {
        return 0;
    };
    f(stmt, op, reset_flag)
}

pub unsafe extern "win64" fn sqlite3_expired(stmt: *mut c_void) -> c_int {
    if let Some(f) = sql_sym!("sqlite3_expired", unsafe extern "C" fn(*mut c_void) -> c_int) {
        f(stmt)
    } else {
        0
    }
}

pub unsafe extern "win64" fn sqlite3_table_column_metadata(
    db: *mut c_void,
    db_name: *const c_char,
    table_name: *const c_char,
    col_name: *const c_char,
    pz_data_type: *mut *const c_char,
    pz_coll_seq: *mut *const c_char,
    p_not_null: *mut c_int,
    p_primary_key: *mut c_int,
    p_autoinc: *mut c_int,
) -> c_int {
    let Some(f) = sql_sym!(
        "sqlite3_table_column_metadata",
        unsafe extern "C" fn(
            *mut c_void,
            *const c_char,
            *const c_char,
            *const c_char,
            *mut *const c_char,
            *mut *const c_char,
            *mut c_int,
            *mut c_int,
            *mut c_int,
        ) -> c_int
    ) else {
        return SQLITE_ERROR;
    };
    let mut dt: *const c_char = std::ptr::null();
    let mut cs: *const c_char = std::ptr::null();
    let mut nn: c_int = 0;
    let mut pk: c_int = 0;
    let mut ai: c_int = 0;
    let rc = f(
        db,
        db_name,
        table_name,
        col_name,
        if pz_data_type.is_null() { std::ptr::null_mut() } else { &mut dt },
        if pz_coll_seq.is_null() { std::ptr::null_mut() } else { &mut cs },
        if p_not_null.is_null() { std::ptr::null_mut() } else { &mut nn },
        if p_primary_key.is_null() { std::ptr::null_mut() } else { &mut pk },
        if p_autoinc.is_null() { std::ptr::null_mut() } else { &mut ai },
    );
    if !pz_data_type.is_null() {
        std::ptr::write_unaligned(pz_data_type, dt);
    }
    if !pz_coll_seq.is_null() {
        std::ptr::write_unaligned(pz_coll_seq, cs);
    }
    if !p_not_null.is_null() {
        std::ptr::write_unaligned(p_not_null, nn);
    }
    if !p_primary_key.is_null() {
        std::ptr::write_unaligned(p_primary_key, pk);
    }
    if !p_autoinc.is_null() {
        std::ptr::write_unaligned(p_autoinc, ai);
    }
    rc
}

// ---------------------------------------------------------------------------
// Memory, mutex, randomness, sleep, and status APIs
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn sqlite3_malloc(n: c_int) -> *mut c_void {
    if n <= 0 {
        return std::ptr::null_mut();
    }
    if let Some(f) = sql_sym!("sqlite3_malloc", unsafe extern "C" fn(c_int) -> *mut c_void) {
        allocations::returned(f(n), n as usize)
    } else {
        libc::malloc(n as usize)
    }
}

pub unsafe extern "win64" fn sqlite3_malloc64(n: u64) -> *mut c_void {
    if n == 0 {
        return std::ptr::null_mut();
    }
    if let Some(f) = sql_sym!("sqlite3_malloc64", unsafe extern "C" fn(u64) -> *mut c_void) {
        allocations::returned(f(n), n as usize)
    } else {
        libc::malloc(n as usize)
    }
}

pub unsafe extern "win64" fn sqlite3_realloc(ptr: *mut c_void, n: c_int) -> *mut c_void {
    if let Some(f) = sql_sym!(
        "sqlite3_realloc",
        unsafe extern "C" fn(*mut c_void, c_int) -> *mut c_void
    ) {
        allocations::reallocate(ptr, n.max(0) as usize, || f(ptr, n))
    } else if n <= 0 {
        libc::free(ptr);
        std::ptr::null_mut()
    } else {
        libc::realloc(ptr, n as usize)
    }
}

pub unsafe extern "win64" fn sqlite3_realloc64(ptr: *mut c_void, n: u64) -> *mut c_void {
    if let Some(f) = sql_sym!(
        "sqlite3_realloc64",
        unsafe extern "C" fn(*mut c_void, u64) -> *mut c_void
    ) {
        allocations::reallocate(ptr, n as usize, || f(ptr, n))
    } else if n == 0 {
        libc::free(ptr);
        std::ptr::null_mut()
    } else {
        libc::realloc(ptr, n as usize)
    }
}

pub unsafe extern "win64" fn sqlite3_free(ptr: *mut c_void) {
    if ptr.is_null() {
        return;
    }
    allocations::relinquish(ptr);
    if let Some(f) = sql_sym!("sqlite3_free", unsafe extern "C" fn(*mut c_void)) {
        f(ptr);
    } else {
        libc::free(ptr);
    }
}

pub unsafe extern "win64" fn sqlite3_msize(ptr: *mut c_void) -> u64 {
    if let Some(f) = sql_sym!("sqlite3_msize", unsafe extern "C" fn(*mut c_void) -> u64) {
        f(ptr)
    } else {
        0
    }
}

pub unsafe extern "win64" fn sqlite3_memory_used() -> i64 {
    if let Some(f) = sql_sym!("sqlite3_memory_used", unsafe extern "C" fn() -> i64) {
        f()
    } else {
        0
    }
}

pub unsafe extern "win64" fn sqlite3_memory_highwater(reset_flag: c_int) -> i64 {
    if let Some(f) = sql_sym!(
        "sqlite3_memory_highwater",
        unsafe extern "C" fn(c_int) -> i64
    ) {
        f(reset_flag)
    } else {
        0
    }
}

pub unsafe extern "win64" fn sqlite3_release_memory(n: c_int) -> c_int {
    if let Some(f) = sql_sym!("sqlite3_release_memory", unsafe extern "C" fn(c_int) -> c_int) {
        f(n)
    } else {
        0
    }
}

pub unsafe extern "win64" fn sqlite3_soft_heap_limit(n: c_int) {
    if let Some(f) = sql_sym!("sqlite3_soft_heap_limit", unsafe extern "C" fn(c_int)) {
        f(n);
    }
}

pub unsafe extern "win64" fn sqlite3_soft_heap_limit64(n: i64) -> i64 {
    if let Some(f) = sql_sym!(
        "sqlite3_soft_heap_limit64",
        unsafe extern "C" fn(i64) -> i64
    ) {
        f(n)
    } else {
        0
    }
}

pub unsafe extern "win64" fn sqlite3_hard_heap_limit64(n: i64) -> i64 {
    if let Some(f) = sql_sym!(
        "sqlite3_hard_heap_limit64",
        unsafe extern "C" fn(i64) -> i64
    ) {
        f(n)
    } else {
        0
    }
}

pub unsafe extern "win64" fn sqlite3_randomness(n: c_int, p: *mut c_void) {
    if n <= 0 || p.is_null() {
        return;
    }
    if let Some(f) = sql_sym!("sqlite3_randomness", unsafe extern "C" fn(c_int, *mut c_void)) {
        f(n, p);
    } else {
        libc::arc4random_buf(p, n as usize);
    }
}

pub unsafe extern "win64" fn sqlite3_sleep(ms: c_int) -> c_int {
    if ms <= 0 {
        return 0;
    }
    std::thread::sleep(std::time::Duration::from_millis(ms as u64));
    ms
}

pub unsafe extern "win64" fn sqlite3_mutex_alloc(id: c_int) -> *mut c_void {
    if let Some(f) = sql_sym!(
        "sqlite3_mutex_alloc",
        unsafe extern "C" fn(c_int) -> *mut c_void
    ) {
        f(id)
    } else {
        std::ptr::null_mut()
    }
}

pub unsafe extern "win64" fn sqlite3_mutex_free(m: *mut c_void) {
    if let Some(f) = sql_sym!("sqlite3_mutex_free", unsafe extern "C" fn(*mut c_void)) {
        f(m);
    }
}

pub unsafe extern "win64" fn sqlite3_mutex_enter(m: *mut c_void) {
    if let Some(f) = sql_sym!("sqlite3_mutex_enter", unsafe extern "C" fn(*mut c_void)) {
        f(m);
    }
}

pub unsafe extern "win64" fn sqlite3_mutex_try(m: *mut c_void) -> c_int {
    if let Some(f) = sql_sym!("sqlite3_mutex_try", unsafe extern "C" fn(*mut c_void) -> c_int) {
        f(m)
    } else {
        SQLITE_OK
    }
}

pub unsafe extern "win64" fn sqlite3_mutex_leave(m: *mut c_void) {
    if let Some(f) = sql_sym!("sqlite3_mutex_leave", unsafe extern "C" fn(*mut c_void)) {
        f(m);
    }
}

pub unsafe extern "win64" fn sqlite3_status(
    op: c_int,
    p_cur: *mut c_int,
    p_hiwtr: *mut c_int,
    reset_flag: c_int,
) -> c_int {
    let Some(f) = sql_sym!(
        "sqlite3_status",
        unsafe extern "C" fn(c_int, *mut c_int, *mut c_int, c_int) -> c_int
    ) else {
        return SQLITE_ERROR;
    };
    let mut cur: c_int = 0;
    let mut hi: c_int = 0;
    let rc = f(op, &mut cur, &mut hi, reset_flag);
    if !p_cur.is_null() {
        std::ptr::write_unaligned(p_cur, cur);
    }
    if !p_hiwtr.is_null() {
        std::ptr::write_unaligned(p_hiwtr, hi);
    }
    rc
}

pub unsafe extern "win64" fn sqlite3_status64(
    op: c_int,
    p_cur: *mut i64,
    p_hiwtr: *mut i64,
    reset_flag: c_int,
) -> c_int {
    let Some(f) = sql_sym!(
        "sqlite3_status64",
        unsafe extern "C" fn(c_int, *mut i64, *mut i64, c_int) -> c_int
    ) else {
        return SQLITE_ERROR;
    };
    let mut cur: i64 = 0;
    let mut hi: i64 = 0;
    let rc = f(op, &mut cur, &mut hi, reset_flag);
    if !p_cur.is_null() {
        std::ptr::write_unaligned(p_cur, cur);
    }
    if !p_hiwtr.is_null() {
        std::ptr::write_unaligned(p_hiwtr, hi);
    }
    rc
}

pub unsafe extern "win64" fn sqlite3_db_status(
    db: *mut c_void,
    op: c_int,
    p_cur: *mut c_int,
    p_hiwtr: *mut c_int,
    reset_flag: c_int,
) -> c_int {
    let Some(f) = sql_sym!(
        "sqlite3_db_status",
        unsafe extern "C" fn(*mut c_void, c_int, *mut c_int, *mut c_int, c_int) -> c_int
    ) else {
        return SQLITE_ERROR;
    };
    let mut cur: c_int = 0;
    let mut hi: c_int = 0;
    let rc = f(db, op, &mut cur, &mut hi, reset_flag);
    if !p_cur.is_null() {
        std::ptr::write_unaligned(p_cur, cur);
    }
    if !p_hiwtr.is_null() {
        std::ptr::write_unaligned(p_hiwtr, hi);
    }
    rc
}

pub unsafe extern "win64" fn sqlite3_db_status64(
    db: *mut c_void,
    op: c_int,
    p_cur: *mut i64,
    p_hiwtr: *mut i64,
    reset_flag: c_int,
) -> c_int {
    if let Some(f) = sql_sym!(
        "sqlite3_db_status64",
        unsafe extern "C" fn(*mut c_void, c_int, *mut i64, *mut i64, c_int) -> c_int
    ) {
        let mut cur: i64 = 0;
        let mut hi: i64 = 0;
        let rc = f(db, op, &mut cur, &mut hi, reset_flag);
        if !p_cur.is_null() {
            std::ptr::write_unaligned(p_cur, cur);
        }
        if !p_hiwtr.is_null() {
            std::ptr::write_unaligned(p_hiwtr, hi);
        }
        rc
    } else {
        let mut cur: c_int = 0;
        let mut hi: c_int = 0;
        let rc = sqlite3_db_status(db, op, &mut cur, &mut hi, reset_flag);
        if !p_cur.is_null() {
            std::ptr::write_unaligned(p_cur, cur as i64);
        }
        if !p_hiwtr.is_null() {
            std::ptr::write_unaligned(p_hiwtr, hi as i64);
        }
        rc
    }
}

// ---------------------------------------------------------------------------
// Configuration (varargs dispatched safely by opcode)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn sqlite3_config(op: c_int, a1: usize, a2: usize) -> c_int {
    let Some(f) = sql_sym!(
        "sqlite3_config",
        unsafe extern "C" fn(c_int, ...) -> c_int
    ) else {
        return SQLITE_ERROR;
    };
    match op {
        SQLITE_CONFIG_SINGLETHREAD | SQLITE_CONFIG_MULTITHREAD | SQLITE_CONFIG_SERIALIZED => f(op),
        SQLITE_CONFIG_MEMSTATUS
        | SQLITE_CONFIG_URI
        | SQLITE_CONFIG_COVERING_INDEX_SCAN
        | SQLITE_CONFIG_STMTJRNL_SPILL
        | SQLITE_CONFIG_SMALL_MALLOC
        | SQLITE_CONFIG_SORTERREF_SIZE => f(op, a1 as c_int),
        SQLITE_CONFIG_LOOKASIDE => f(op, a1 as c_int, a2 as c_int),
        SQLITE_CONFIG_MMAP_SIZE => f(op, a1 as i64, a2 as i64),
        SQLITE_CONFIG_MEMDB_MAXSIZE => f(op, a1 as i64),
        _ => SQLITE_ERROR,
    }
}

pub unsafe extern "win64" fn sqlite3_db_config(
    db: *mut c_void,
    op: c_int,
    a1: usize,
    a2: usize,
) -> c_int {
    if db.is_null() {
        return SQLITE_MISUSE;
    }
    let Some(f) = sql_sym!(
        "sqlite3_db_config",
        unsafe extern "C" fn(*mut c_void, c_int, ...) -> c_int
    ) else {
        return SQLITE_ERROR;
    };
    match op {
        SQLITE_DBCONFIG_MAINDBNAME => f(db, op, a1 as *const c_char),
        SQLITE_DBCONFIG_ENABLE_FKEY
        | SQLITE_DBCONFIG_ENABLE_TRIGGER
        | SQLITE_DBCONFIG_ENABLE_FTS3_TOKENIZER
        | SQLITE_DBCONFIG_ENABLE_LOAD_EXTENSION
        | SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE
        | SQLITE_DBCONFIG_ENABLE_QPSG
        | SQLITE_DBCONFIG_TRIGGER_EQP
        | SQLITE_DBCONFIG_RESET_DATABASE
        | SQLITE_DBCONFIG_DEFENSIVE
        | SQLITE_DBCONFIG_WRITABLE_SCHEMA
        | SQLITE_DBCONFIG_LEGACY_ALTER_TABLE
        | SQLITE_DBCONFIG_DQS_DML
        | SQLITE_DBCONFIG_DQS_DDL
        | SQLITE_DBCONFIG_ENABLE_VIEW
        | SQLITE_DBCONFIG_LEGACY_FILE_FORMAT
        | SQLITE_DBCONFIG_TRUSTED_SCHEMA => {
            let out_ptr = a2 as *mut c_int;
            let mut out_val: c_int = 0;
            let rc = f(
                db,
                op,
                a1 as c_int,
                if out_ptr.is_null() {
                    std::ptr::null_mut()
                } else {
                    &mut out_val as *mut c_int
                },
            );
            if !out_ptr.is_null() {
                std::ptr::write_unaligned(out_ptr, out_val);
            }
            rc
        }
        _ => SQLITE_ERROR,
    }
}

// ---------------------------------------------------------------------------
// Backup, incremental BLOB I/O, WAL, serialize/deserialize, URI, keywords
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn sqlite3_backup_init(
    p_dest: *mut c_void,
    z_dest_name: *const c_char,
    p_source: *mut c_void,
    z_source_name: *const c_char,
) -> *mut c_void {
    let Some(f) = sql_sym!(
        "sqlite3_backup_init",
        unsafe extern "C" fn(*mut c_void, *const c_char, *mut c_void, *const c_char) -> *mut c_void
    ) else {
        return std::ptr::null_mut();
    };
    f(p_dest, z_dest_name, p_source, z_source_name)
}

pub unsafe extern "win64" fn sqlite3_backup_step(p: *mut c_void, n_page: c_int) -> c_int {
    let Some(f) = sql_sym!(
        "sqlite3_backup_step",
        unsafe extern "C" fn(*mut c_void, c_int) -> c_int
    ) else {
        return SQLITE_ERROR;
    };
    f(p, n_page)
}

pub unsafe extern "win64" fn sqlite3_backup_finish(p: *mut c_void) -> c_int {
    let Some(f) = sql_sym!(
        "sqlite3_backup_finish",
        unsafe extern "C" fn(*mut c_void) -> c_int
    ) else {
        return SQLITE_OK;
    };
    f(p)
}

pub unsafe extern "win64" fn sqlite3_backup_remaining(p: *mut c_void) -> c_int {
    let Some(f) = sql_sym!(
        "sqlite3_backup_remaining",
        unsafe extern "C" fn(*mut c_void) -> c_int
    ) else {
        return 0;
    };
    f(p)
}

pub unsafe extern "win64" fn sqlite3_backup_pagecount(p: *mut c_void) -> c_int {
    let Some(f) = sql_sym!(
        "sqlite3_backup_pagecount",
        unsafe extern "C" fn(*mut c_void) -> c_int
    ) else {
        return 0;
    };
    f(p)
}

pub unsafe extern "win64" fn sqlite3_blob_open(
    db: *mut c_void,
    z_db: *const c_char,
    z_table: *const c_char,
    z_column: *const c_char,
    i_row: i64,
    flags: c_int,
    pp_blob: *mut *mut c_void,
) -> c_int {
    if pp_blob.is_null() {
        return SQLITE_MISUSE;
    }
    let Some(f) = sql_sym!(
        "sqlite3_blob_open",
        unsafe extern "C" fn(
            *mut c_void,
            *const c_char,
            *const c_char,
            *const c_char,
            i64,
            c_int,
            *mut *mut c_void,
        ) -> c_int
    ) else {
        return SQLITE_ERROR;
    };
    let mut blob: *mut c_void = std::ptr::null_mut();
    let rc = f(db, z_db, z_table, z_column, i_row, flags, &mut blob);
    std::ptr::write_unaligned(pp_blob, blob);
    rc
}

pub unsafe extern "win64" fn sqlite3_blob_reopen(blob: *mut c_void, i_row: i64) -> c_int {
    let Some(f) = sql_sym!(
        "sqlite3_blob_reopen",
        unsafe extern "C" fn(*mut c_void, i64) -> c_int
    ) else {
        return SQLITE_ERROR;
    };
    f(blob, i_row)
}

pub unsafe extern "win64" fn sqlite3_blob_close(blob: *mut c_void) -> c_int {
    let Some(f) = sql_sym!(
        "sqlite3_blob_close",
        unsafe extern "C" fn(*mut c_void) -> c_int
    ) else {
        return SQLITE_OK;
    };
    f(blob)
}

pub unsafe extern "win64" fn sqlite3_blob_bytes(blob: *mut c_void) -> c_int {
    let Some(f) = sql_sym!(
        "sqlite3_blob_bytes",
        unsafe extern "C" fn(*mut c_void) -> c_int
    ) else {
        return 0;
    };
    f(blob)
}

pub unsafe extern "win64" fn sqlite3_blob_read(
    blob: *mut c_void,
    z: *mut c_void,
    n: c_int,
    i_offset: c_int,
) -> c_int {
    let Some(f) = sql_sym!(
        "sqlite3_blob_read",
        unsafe extern "C" fn(*mut c_void, *mut c_void, c_int, c_int) -> c_int
    ) else {
        return SQLITE_ERROR;
    };
    f(blob, z, n, i_offset)
}

pub unsafe extern "win64" fn sqlite3_blob_write(
    blob: *mut c_void,
    z: *const c_void,
    n: c_int,
    i_offset: c_int,
) -> c_int {
    let Some(f) = sql_sym!(
        "sqlite3_blob_write",
        unsafe extern "C" fn(*mut c_void, *const c_void, c_int, c_int) -> c_int
    ) else {
        return SQLITE_ERROR;
    };
    f(blob, z, n, i_offset)
}

pub unsafe extern "win64" fn sqlite3_wal_autocheckpoint(db: *mut c_void, n: c_int) -> c_int {
    let Some(f) = sql_sym!(
        "sqlite3_wal_autocheckpoint",
        unsafe extern "C" fn(*mut c_void, c_int) -> c_int
    ) else {
        return SQLITE_ERROR;
    };
    f(db, n)
}

pub unsafe extern "win64" fn sqlite3_wal_checkpoint(
    db: *mut c_void,
    z_db: *const c_char,
) -> c_int {
    let Some(f) = sql_sym!(
        "sqlite3_wal_checkpoint",
        unsafe extern "C" fn(*mut c_void, *const c_char) -> c_int
    ) else {
        return SQLITE_ERROR;
    };
    f(db, z_db)
}

pub unsafe extern "win64" fn sqlite3_wal_checkpoint_v2(
    db: *mut c_void,
    z_db: *const c_char,
    mode: c_int,
    pn_log: *mut c_int,
    pn_ckpt: *mut c_int,
) -> c_int {
    let Some(f) = sql_sym!(
        "sqlite3_wal_checkpoint_v2",
        unsafe extern "C" fn(*mut c_void, *const c_char, c_int, *mut c_int, *mut c_int) -> c_int
    ) else {
        return SQLITE_ERROR;
    };
    let mut n_log: c_int = 0;
    let mut n_ckpt: c_int = 0;
    let rc = f(
        db,
        z_db,
        mode,
        if pn_log.is_null() { std::ptr::null_mut() } else { &mut n_log },
        if pn_ckpt.is_null() { std::ptr::null_mut() } else { &mut n_ckpt },
    );
    if !pn_log.is_null() {
        std::ptr::write_unaligned(pn_log, n_log);
    }
    if !pn_ckpt.is_null() {
        std::ptr::write_unaligned(pn_ckpt, n_ckpt);
    }
    rc
}

pub unsafe extern "win64" fn sqlite3_serialize(
    db: *mut c_void,
    schema: *const c_char,
    pi_size: *mut i64,
    flags: u32,
) -> *mut u8 {
    let Some(f) = sql_sym!(
        "sqlite3_serialize",
        unsafe extern "C" fn(*mut c_void, *const c_char, *mut i64, u32) -> *mut u8
    ) else {
        return std::ptr::null_mut();
    };
    let mut sz: i64 = 0;
    let ptr = f(
        db,
        schema,
        if pi_size.is_null() { std::ptr::null_mut() } else { &mut sz },
        flags,
    );
    if !pi_size.is_null() {
        std::ptr::write_unaligned(pi_size, sz);
    }
    ptr
}

pub unsafe extern "win64" fn sqlite3_deserialize(
    db: *mut c_void,
    schema: *const c_char,
    data: *mut u8,
    db_size: i64,
    sz_buf: i64,
    flags: u32,
) -> c_int {
    let Some(f) = sql_sym!(
        "sqlite3_deserialize",
        unsafe extern "C" fn(*mut c_void, *const c_char, *mut u8, i64, i64, u32) -> c_int
    ) else {
        return SQLITE_ERROR;
    };
    // SQLITE_DESERIALIZE_FREEONCLOSE transfers the buffer even on failure.
    if flags & 1 != 0 {
        allocations::relinquish(data);
    }
    f(db, schema, data, db_size, sz_buf, flags)
}

// Wine 12.0-rc2 dlls/winsqlite3/winsqlite3.spec (Wine project,
// LGPL-2.1-or-later) and include/winsqlite/winsqlite3.h (public domain).
// These are SQLite filename objects with an embedded URI parameter list.
// They are never opened or translated into host paths by these helpers.
pub unsafe extern "win64" fn sqlite3_create_filename(
    database: *const c_char,
    journal: *const c_char,
    wal: *const c_char,
    count: c_int,
    params: *const *const c_char,
) -> *const c_char {
    if database.is_null()
        || journal.is_null()
        || wal.is_null()
        || count < 0
        || (count != 0 && params.is_null())
    {
        return std::ptr::null();
    }
    let Some(slots) = count.checked_mul(2) else {
        return std::ptr::null();
    };
    // Count denotes key/value pairs. Verify the *entire* guest pointer
    // table before trying to reserve a potentially huge aligned copy.
    let Some(bytes) = (slots as usize).checked_mul(size_of::<*const c_char>()) else {
        return std::ptr::null();
    };
    if crate::kernel32::memory::inaccessible(params as usize, bytes, false).is_some() {
        return std::ptr::null();
    }
    let Some(create) = sql_sym!(
        "sqlite3_create_filename",
        unsafe extern "C" fn(
            *const c_char,
            *const c_char,
            *const c_char,
            c_int,
            *const *const c_char,
        ) -> *const c_char
    ) else {
        return std::ptr::null();
    };
    let mut aligned = Vec::new();
    if aligned.try_reserve_exact(slots as usize).is_err() {
        return std::ptr::null();
    }
    for i in 0..slots as usize {
        let p = params.add(i).read_unaligned();
        if p.is_null() || crate::kernel32::memory::inaccessible(p as usize, 1, false).is_some()
            || (i % 2 == 0 && p.read() == 0)
        {
            return std::ptr::null();
        }
        aligned.push(p);
    }
    create(database, journal, wal, count, aligned.as_ptr())
}

pub unsafe extern "win64" fn sqlite3_free_filename(filename: *const c_char) {
    if !filename.is_null() {
        if let Some(free) = sql_sym!("sqlite3_free_filename", unsafe extern "C" fn(*const c_char)) {
            free(filename);
        }
    }
}

pub unsafe extern "win64" fn sqlite3_filename_database(filename: *const c_char) -> *const c_char {
    let Some(get) = sql_sym!(
        "sqlite3_filename_database",
        unsafe extern "C" fn(*const c_char) -> *const c_char
    ) else {
        return std::ptr::null();
    };
    if filename.is_null() {
        std::ptr::null()
    } else {
        get(filename)
    }
}

pub unsafe extern "win64" fn sqlite3_filename_journal(filename: *const c_char) -> *const c_char {
    let Some(get) = sql_sym!(
        "sqlite3_filename_journal",
        unsafe extern "C" fn(*const c_char) -> *const c_char
    ) else {
        return std::ptr::null();
    };
    if filename.is_null() {
        std::ptr::null()
    } else {
        get(filename)
    }
}

pub unsafe extern "win64" fn sqlite3_filename_wal(filename: *const c_char) -> *const c_char {
    let Some(get) = sql_sym!(
        "sqlite3_filename_wal",
        unsafe extern "C" fn(*const c_char) -> *const c_char
    ) else {
        return std::ptr::null();
    };
    if filename.is_null() {
        std::ptr::null()
    } else {
        get(filename)
    }
}

pub unsafe extern "win64" fn sqlite3_set_errmsg(
    db: *mut c_void,
    code: c_int,
    message: *const c_char,
) -> c_int {
    if db.is_null() {
        return SQLITE_MISUSE;
    }
    let Some(set) = sql_sym!(
        "sqlite3_set_errmsg",
        unsafe extern "C" fn(*mut c_void, c_int, *const c_char) -> c_int
    ) else {
        return SQLITE_ERROR;
    };
    set(db, code, message)
}

pub unsafe extern "win64" fn sqlite3_setlk_timeout(
    db: *mut c_void,
    milliseconds: c_int,
    flags: c_int,
) -> c_int {
    if db.is_null() || milliseconds < -1 {
        return SQLITE_MISUSE;
    }
    let Some(set) = sql_sym!(
        "sqlite3_setlk_timeout",
        unsafe extern "C" fn(*mut c_void, c_int, c_int) -> c_int
    ) else {
        return SQLITE_ERROR;
    };
    set(db, milliseconds, flags)
}

// Keep host extension data separate from guest wrapper contexts. SQLite
// owns the context after set_clientdata, including deferred close_v2 and
// allocation-failure paths. Only the guest dispatch bridge calls xDestroy.
unsafe fn client_data_name(name: *const c_char) -> Vec<u8> {
    let mut key = b"\x01__pf_winsqlite3_clientdata:".to_vec();
    key.extend_from_slice(CStr::from_ptr(name).to_bytes_with_nul());
    key
}

unsafe extern "C" fn client_data_destroy(raw: *mut c_void) {
    if !raw.is_null() {
        let ctx = Box::from_raw(raw.cast::<GuestHook>());
        if ctx.guest_fn != 0 {
            let _ = crate::call_guest8(ctx.guest_fn, ctx.guest_arg as u64, 0, 0, 0, 0, 0, 0, 0);
        }
    }
}

pub unsafe extern "win64" fn sqlite3_set_clientdata(
    db: *mut c_void,
    name: *const c_char,
    value: *mut c_void,
    destroy: usize,
) -> c_int {
    if db.is_null() || name.is_null() {
        return SQLITE_MISUSE;
    }
    let Some(set) = sql_sym!(
        "sqlite3_set_clientdata",
        unsafe extern "C" fn(
            *mut c_void,
            *const c_char,
            *mut c_void,
            Option<unsafe extern "C" fn(*mut c_void)>,
        ) -> c_int
    ) else {
        return SQLITE_ERROR;
    };
    let key = client_data_name(name);
    if value.is_null() {
        return set(db, key.as_ptr().cast(), std::ptr::null_mut(), None);
    }
    let ctx = Box::into_raw(Box::new(GuestHook {
        guest_fn: destroy,
        guest_arg: value as usize,
    }));
    set(
        db,
        key.as_ptr().cast(),
        ctx.cast(),
        Some(client_data_destroy),
    )
}

pub unsafe extern "win64" fn sqlite3_get_clientdata(
    db: *mut c_void,
    name: *const c_char,
) -> *mut c_void {
    if db.is_null() || name.is_null() {
        return std::ptr::null_mut();
    }
    let Some(get) = sql_sym!(
        "sqlite3_get_clientdata",
        unsafe extern "C" fn(*mut c_void, *const c_char) -> *mut c_void
    ) else {
        return std::ptr::null_mut();
    };
    let key = client_data_name(name);
    // Keep the context alive through the pointer read in serialized mode.
    // Multi-thread mode already requires callers to serialize connection use.
    let lock = sqlite3_db_mutex(db);
    if !lock.is_null() {
        sqlite3_mutex_enter(lock);
    }
    let raw = get(db, key.as_ptr().cast()).cast::<GuestHook>();
    let result = if raw.is_null() {
        std::ptr::null_mut()
    } else {
        (*raw).guest_arg as *mut c_void
    };
    if !lock.is_null() {
        sqlite3_mutex_leave(lock);
    }
    result
}

pub unsafe extern "win64" fn sqlite3_uri_parameter(
    z_filename: *const c_char,
    z_param: *const c_char,
) -> *const c_char {
    let Some(f) = sql_sym!(
        "sqlite3_uri_parameter",
        unsafe extern "C" fn(*const c_char, *const c_char) -> *const c_char
    ) else {
        return std::ptr::null();
    };
    f(z_filename, z_param)
}

pub unsafe extern "win64" fn sqlite3_uri_boolean(
    z_filename: *const c_char,
    z_param: *const c_char,
    b_default: c_int,
) -> c_int {
    let Some(f) = sql_sym!(
        "sqlite3_uri_boolean",
        unsafe extern "C" fn(*const c_char, *const c_char, c_int) -> c_int
    ) else {
        return b_default;
    };
    f(z_filename, z_param, b_default)
}

pub unsafe extern "win64" fn sqlite3_uri_int64(
    z_filename: *const c_char,
    z_param: *const c_char,
    b_default: i64,
) -> i64 {
    let Some(f) = sql_sym!(
        "sqlite3_uri_int64",
        unsafe extern "C" fn(*const c_char, *const c_char, i64) -> i64
    ) else {
        return b_default;
    };
    f(z_filename, z_param, b_default)
}

pub unsafe extern "win64" fn sqlite3_uri_key(
    z_filename: *const c_char,
    n: c_int,
) -> *const c_char {
    let Some(f) = sql_sym!(
        "sqlite3_uri_key",
        unsafe extern "C" fn(*const c_char, c_int) -> *const c_char
    ) else {
        return std::ptr::null();
    };
    f(z_filename, n)
}

pub unsafe extern "win64" fn sqlite3_keyword_count() -> c_int {
    if let Some(f) = sql_sym!("sqlite3_keyword_count", unsafe extern "C" fn() -> c_int) {
        f()
    } else {
        0
    }
}

pub unsafe extern "win64" fn sqlite3_keyword_name(
    i: c_int,
    pz_name: *mut *const c_char,
    pn_name: *mut c_int,
) -> c_int {
    let Some(f) = sql_sym!(
        "sqlite3_keyword_name",
        unsafe extern "C" fn(c_int, *mut *const c_char, *mut c_int) -> c_int
    ) else {
        return SQLITE_ERROR;
    };
    let mut name: *const c_char = std::ptr::null();
    let mut len: c_int = 0;
    let rc = f(i, &mut name, &mut len);
    if !pz_name.is_null() {
        std::ptr::write_unaligned(pz_name, name);
    }
    if !pn_name.is_null() {
        std::ptr::write_unaligned(pn_name, len);
    }
    rc
}

pub unsafe extern "win64" fn sqlite3_keyword_check(z_name: *const c_char, n: c_int) -> c_int {
    if let Some(f) = sql_sym!(
        "sqlite3_keyword_check",
        unsafe extern "C" fn(*const c_char, c_int) -> c_int
    ) {
        f(z_name, n)
    } else {
        0
    }
}

pub unsafe extern "win64" fn sqlite3_stricmp(a: *const c_char, b: *const c_char) -> c_int {
    if let Some(f) = sql_sym!(
        "sqlite3_stricmp",
        unsafe extern "C" fn(*const c_char, *const c_char) -> c_int
    ) {
        f(a, b)
    } else {
        0
    }
}

pub unsafe extern "win64" fn sqlite3_strnicmp(
    a: *const c_char,
    b: *const c_char,
    n: c_int,
) -> c_int {
    if let Some(f) = sql_sym!(
        "sqlite3_strnicmp",
        unsafe extern "C" fn(*const c_char, *const c_char, c_int) -> c_int
    ) {
        f(a, b, n)
    } else {
        0
    }
}

pub unsafe extern "win64" fn sqlite3_strglob(z_glob: *const c_char, z_str: *const c_char) -> c_int {
    if let Some(f) = sql_sym!(
        "sqlite3_strglob",
        unsafe extern "C" fn(*const c_char, *const c_char) -> c_int
    ) {
        f(z_glob, z_str)
    } else {
        1
    }
}

pub unsafe extern "win64" fn sqlite3_strlike(
    z_glob: *const c_char,
    z_str: *const c_char,
    c_esc: u32,
) -> c_int {
    if let Some(f) = sql_sym!(
        "sqlite3_strlike",
        unsafe extern "C" fn(*const c_char, *const c_char, u32) -> c_int
    ) {
        f(z_glob, z_str, c_esc)
    } else {
        1
    }
}

// ---------------------------------------------------------------------------
// Dynamic sqlite3_str_* builders and sqlite3_snprintf / sqlite3_mprintf
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn sqlite3_str_new(db: *mut c_void) -> *mut c_void {
    if let Some(f) = sql_sym!(
        "sqlite3_str_new",
        unsafe extern "C" fn(*mut c_void) -> *mut c_void
    ) {
        f(db)
    } else {
        std::ptr::null_mut()
    }
}

pub unsafe extern "win64" fn sqlite3_str_finish(s: *mut c_void) -> *mut c_char {
    if let Some(f) = sql_sym!(
        "sqlite3_str_finish",
        unsafe extern "C" fn(*mut c_void) -> *mut c_char
    ) {
        allocations::returned_string(f(s))
    } else {
        std::ptr::null_mut()
    }
}

pub unsafe extern "win64" fn sqlite3_str_append(s: *mut c_void, z: *const c_char, n: c_int) {
    if let Some(f) = sql_sym!(
        "sqlite3_str_append",
        unsafe extern "C" fn(*mut c_void, *const c_char, c_int)
    ) {
        f(s, z, n);
    }
}

pub unsafe extern "win64" fn sqlite3_str_appendall(s: *mut c_void, z: *const c_char) {
    if let Some(f) = sql_sym!(
        "sqlite3_str_appendall",
        unsafe extern "C" fn(*mut c_void, *const c_char)
    ) {
        f(s, z);
    }
}

pub unsafe extern "win64" fn sqlite3_str_appendchar(s: *mut c_void, n: c_int, c: c_char) {
    if let Some(f) = sql_sym!(
        "sqlite3_str_appendchar",
        unsafe extern "C" fn(*mut c_void, c_int, c_char)
    ) {
        f(s, n, c);
    }
}

pub unsafe extern "win64" fn sqlite3_str_reset(s: *mut c_void) {
    if let Some(f) = sql_sym!("sqlite3_str_reset", unsafe extern "C" fn(*mut c_void)) {
        f(s);
    }
}

pub unsafe extern "win64" fn sqlite3_str_errcode(s: *mut c_void) -> c_int {
    if let Some(f) = sql_sym!(
        "sqlite3_str_errcode",
        unsafe extern "C" fn(*mut c_void) -> c_int
    ) {
        f(s)
    } else {
        SQLITE_NOMEM
    }
}

pub unsafe extern "win64" fn sqlite3_str_length(s: *mut c_void) -> c_int {
    if let Some(f) = sql_sym!(
        "sqlite3_str_length",
        unsafe extern "C" fn(*mut c_void) -> c_int
    ) {
        f(s)
    } else {
        0
    }
}

pub unsafe extern "win64" fn sqlite3_str_value(s: *mut c_void) -> *mut c_char {
    if let Some(f) = sql_sym!(
        "sqlite3_str_value",
        unsafe extern "C" fn(*mut c_void) -> *mut c_char
    ) {
        f(s)
    } else {
        std::ptr::null_mut()
    }
}

// Wine 12.0-rc2 dlls/winsqlite3/winsqlite3.spec and the public-domain
// include/winsqlite/winsqlite3.h. Win64 va_list walks eight-byte argument
// slots. Marshal one conversion at a time into native variadic calls, so
// the host handles SQLite's quoting, precision and floating-point rules.
// In particular, a Win64 va_list is never passed to a native va_list API.
struct PrintSlots {
    next: *const u64,
    remaining: usize,
}

impl PrintSlots {
    // The translator exposes the caller's Win64 home area followed by every
    // stack argument. Native unit-test callers have no incoming guest frame.
    #[cfg(not(target_arch = "x86_64"))]
    unsafe fn guest(words: &[u64], fixed: usize) -> Self {
        let (lo, hi) = crate::incoming_rsp();
        Self::from_window(words, fixed, lo, hi)
    }

    #[cfg(not(target_arch = "x86_64"))]
    unsafe fn from_window(words: &[u64], fixed: usize, lo: u64, hi: u64) -> Self {
        let slots = (hi.saturating_sub(lo) / 8) as usize;
        if lo != 0 && slots >= 4 {
            for (index, value) in words[..4].iter().enumerate() {
                (lo as *mut u64).add(index).write_unaligned(*value);
            }
            Self {
                next: (lo as *const u64).add(fixed),
                remaining: slots - fixed,
            }
        } else {
            Self {
                next: words.as_ptr().add(fixed),
                remaining: words.len() - fixed,
            }
        }
    }

    fn varargs(next: *const u64) -> Self {
        Self {
            next,
            remaining: usize::MAX,
        }
    }

    unsafe fn take(&mut self) -> Option<u64> {
        if self.remaining == 0 || self.next.is_null() {
            return None;
        }
        let value = self.next.read_unaligned();
        self.next = self.next.add(1);
        self.remaining -= 1;
        Some(value)
    }
}

unsafe fn append_sqlite_format(
    builder: *mut c_void,
    fmt: *const c_char,
    mut args: PrintSlots,
) -> Option<()> {
    if builder.is_null() || fmt.is_null() {
        return None;
    }
    let append = sql_sym!(
        "sqlite3_str_appendf",
        unsafe extern "C" fn(*mut c_void, *const c_char, ...)
    )?;
    let format = CStr::from_ptr(fmt).to_bytes();
    let mut pos = 0;
    while pos < format.len() {
        let start = pos;
        while pos < format.len() && format[pos] != b'%' {
            pos += 1;
        }
        if pos != start {
            sqlite3_str_append(builder, fmt.add(start), i32::try_from(pos - start).ok()?);
        }
        if pos == format.len() {
            break;
        }
        let pct = pos;
        pos += 1;
        if pos == format.len() || format[pos] == b'%' {
            sqlite3_str_appendchar(builder, 1, b'%' as c_char);
            pos += 1;
            continue;
        }
        while matches!(
            format.get(pos),
            Some(b'-' | b'+' | b' ' | b'#' | b'0' | b'!' | b',')
        ) {
            pos += 1;
        }
        let mut stars = [0i32; 2];
        let mut nstars = 0;
        for precision in [false, true] {
            if precision {
                if format.get(pos) != Some(&b'.') {
                    break;
                }
                pos += 1;
            }
            if format.get(pos) == Some(&b'*') {
                stars[nstars] = args.take()? as i32;
                nstars += 1;
                pos += 1;
            } else {
                while format.get(pos).is_some_and(u8::is_ascii_digit) {
                    pos += 1;
                }
            }
        }
        let mut longs = 0;
        while longs < 2 && format.get(pos) == Some(&b'l') {
            longs += 1;
            pos += 1;
        }
        let kind = *format.get(pos)?;
        pos += 1;
        let conversion = CString::new(&format[pct..pos]).ok()?;
        let spec = conversion.as_ptr();
        macro_rules! emit {
            ($arg:expr) => {
                match nstars {
                    0 => append(builder, spec, $arg),
                    1 => append(builder, spec, stars[0], $arg),
                    _ => append(builder, spec, stars[0], stars[1], $arg),
                }
            };
        }
        match kind {
            b'%' => sqlite3_str_appendchar(builder, 1, b'%' as c_char),
            b'n' => {
                let target = args.take()? as *mut c_int;
                if !target.is_null() {
                    target.write_unaligned(sqlite3_str_length(builder));
                }
            }
            b's' | b'q' | b'Q' | b'w' => emit!(args.take()? as *const c_char),
            // SQLite owns and frees a %z argument allocated by sqlite3_malloc.
            b'z' => {
                let text = args.take()? as *mut c_char;
                allocations::relinquish(text);
                emit!(text)
            }
            b'e' | b'E' | b'f' | b'g' | b'G' => emit!(f64::from_bits(args.take()?)),
            b'c' => emit!(args.take()? as c_int),
            b'p' => emit!(args.take()? as *const c_void),
            b'd' | b'i' | b'r' => match longs {
                2 => emit!(args.take()? as i64),
                // Windows long is 32-bit, even on Win64.
                1 => emit!(args.take()? as i32 as libc::c_long),
                _ => emit!(args.take()? as c_int),
            },
            b'o' | b'u' | b'x' | b'X' => match longs {
                2 => emit!(args.take()?),
                1 => emit!(args.take()? as u32 as libc::c_ulong),
                _ => emit!(args.take()? as u32),
            },
            _ => return None,
        }
    }
    Some(())
}

unsafe fn sqlite_format_alloc(fmt: *const c_char, args: PrintSlots) -> *mut c_char {
    let builder = sqlite3_str_new(std::ptr::null_mut());
    if builder.is_null() {
        return std::ptr::null_mut();
    }
    let complete = append_sqlite_format(builder, fmt, args).is_some();
    let status = sqlite3_str_errcode(builder);
    let result = sqlite3_str_finish(builder);
    if !complete || status != SQLITE_OK {
        sqlite3_free(result.cast());
        return std::ptr::null_mut();
    }
    // str_finish returns NULL for a builder to which nothing was appended,
    // whereas mprintf returns an allocated empty C string.
    if result.is_null() {
        alloc_sqlite_cstring("")
    } else {
        result
    }
}

unsafe fn sqlite_format_copy(
    n: c_int,
    buf: *mut c_char,
    fmt: *const c_char,
    args: PrintSlots,
) -> *mut c_char {
    if n <= 0 || buf.is_null() {
        return buf;
    }
    let result = sqlite_format_alloc(fmt, args);
    if result.is_null() {
        buf.write(0);
        return buf;
    }
    let len = CStr::from_ptr(result).to_bytes().len().min(n as usize - 1);
    std::ptr::copy_nonoverlapping(result, buf, len);
    buf.add(len).write(0);
    sqlite3_free(result.cast());
    buf
}

pub unsafe extern "win64" fn sqlite3_vmprintf(fmt: *const c_char, args: *const u64) -> *mut c_char {
    sqlite_format_alloc(fmt, PrintSlots::varargs(args))
}

pub unsafe extern "win64" fn sqlite3_vsnprintf(
    n: c_int,
    buf: *mut c_char,
    fmt: *const c_char,
    args: *const u64,
) -> *mut c_char {
    sqlite_format_copy(n, buf, fmt, PrintSlots::varargs(args))
}

pub unsafe extern "win64" fn sqlite3_str_vappendf(
    builder: *mut c_void,
    fmt: *const c_char,
    args: *const u64,
) {
    let _ = append_sqlite_format(builder, fmt, PrintSlots::varargs(args));
}

// Win64 x86-64 can tail-call the corresponding va_list entry point after
// spilling the remaining register arguments into their home slots. The
// stack arguments then follow contiguously without a fixed argument cap.
#[cfg(target_arch = "x86_64")]
#[unsafe(naked)]
pub unsafe extern "win64" fn sqlite3_str_appendf(
    builder: *mut c_void,
    fmt: *const c_char,
    a1: u64,
    a2: u64,
    a3: u64,
    a4: u64,
    a5: u64,
    a6: u64,
) {
    std::arch::naked_asm!(
        "mov [rsp+16], rdx",
        "mov [rsp+24], r8",
        "mov [rsp+32], r9",
        "lea r8, [rsp+24]",
        "jmp {target}",
        target = sym sqlite3_str_vappendf,
    )
}

#[cfg(not(target_arch = "x86_64"))]
pub unsafe extern "win64" fn sqlite3_str_appendf(
    builder: *mut c_void,
    fmt: *const c_char,
    a1: u64,
    a2: u64,
    a3: u64,
    a4: u64,
    a5: u64,
    a6: u64,
) {
    let words = [builder as u64, fmt as u64, a1, a2, a3, a4, a5, a6];
    let slots = PrintSlots::guest(&words, 2);
    let _ = append_sqlite_format(builder, fmt, slots);
}

#[cfg(target_arch = "x86_64")]
#[unsafe(naked)]
pub unsafe extern "win64" fn sqlite3_mprintf(
    fmt: *const c_char,
    a1: u64,
    a2: u64,
    a3: u64,
    a4: u64,
    a5: u64,
    a6: u64,
) -> *mut c_char {
    std::arch::naked_asm!(
        "mov [rsp+16], rdx",
        "mov [rsp+24], r8",
        "mov [rsp+32], r9",
        "lea rdx, [rsp+16]",
        "jmp {target}",
        target = sym sqlite3_vmprintf,
    )
}

#[cfg(not(target_arch = "x86_64"))]
pub unsafe extern "win64" fn sqlite3_mprintf(
    fmt: *const c_char,
    a1: u64,
    a2: u64,
    a3: u64,
    a4: u64,
    a5: u64,
    a6: u64,
) -> *mut c_char {
    let words = [fmt as u64, a1, a2, a3, a4, a5, a6];
    let slots = PrintSlots::guest(&words, 1);
    sqlite_format_alloc(fmt, slots)
}

#[cfg(target_arch = "x86_64")]
#[unsafe(naked)]
pub unsafe extern "win64" fn sqlite3_snprintf(
    n: c_int,
    buf: *mut c_char,
    fmt: *const c_char,
    a1: u64,
    a2: u64,
    a3: u64,
    a4: u64,
    a5: u64,
) -> *mut c_char {
    std::arch::naked_asm!(
        "mov [rsp+16], rdx",
        "mov [rsp+24], r8",
        "mov [rsp+32], r9",
        "lea r9, [rsp+32]",
        "jmp {target}",
        target = sym sqlite3_vsnprintf,
    )
}

#[cfg(not(target_arch = "x86_64"))]
pub unsafe extern "win64" fn sqlite3_snprintf(
    n: c_int,
    buf: *mut c_char,
    fmt: *const c_char,
    a1: u64,
    a2: u64,
    a3: u64,
    a4: u64,
    a5: u64,
) -> *mut c_char {
    let words = [n as u64, buf as u64, fmt as u64, a1, a2, a3, a4, a5];
    let slots = PrintSlots::guest(&words, 3);
    sqlite_format_copy(n, buf, fmt, slots)
}

#[cfg(target_arch = "x86_64")]
#[unsafe(naked)]
pub unsafe extern "win64" fn sqlite3_log(
    err_code: c_int,
    fmt: *const c_char,
    a1: u64,
    a2: u64,
    a3: u64,
    a4: u64,
) {
    std::arch::naked_asm!(
        "mov [rsp+16], rdx",
        "mov [rsp+24], r8",
        "mov [rsp+32], r9",
        "lea r8, [rsp+24]",
        "jmp {target}",
        target = sym sqlite3_log_va,
    )
}

#[cfg(not(target_arch = "x86_64"))]
pub unsafe extern "win64" fn sqlite3_log(
    err_code: c_int,
    fmt: *const c_char,
    a1: u64,
    a2: u64,
    a3: u64,
    a4: u64,
) {
    let words = [err_code as u64, fmt as u64, a1, a2, a3, a4];
    let slots = PrintSlots::guest(&words, 2);
    log_slots(err_code, fmt, slots);
}

#[cfg(target_arch = "x86_64")]
unsafe extern "win64" fn sqlite3_log_va(err_code: c_int, fmt: *const c_char, words: *const u64) {
    log_slots(err_code, fmt, PrintSlots::varargs(words));
}

unsafe fn log_slots(err_code: c_int, fmt: *const c_char, slots: PrintSlots) {
    let result = sqlite_format_alloc(fmt, slots);
    if !result.is_null() {
        let msg = CStr::from_ptr(result).to_string_lossy();
        log::debug!("winsqlite3 log({err_code}): {msg}");
        sqlite3_free(result.cast());
    }
}

// ---------------------------------------------------------------------------
// Value and Result APIs (for user-defined SQL functions)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn sqlite3_user_data(ctx: *mut c_void) -> *mut c_void {
    let raw_ud = raw_sqlite3_user_data(ctx);
    if raw_ud.is_null() {
        return std::ptr::null_mut();
    }
    let f = &*(raw_ud as *const GuestFuncCtx);
    f.guest_arg as *mut c_void
}

pub unsafe extern "win64" fn sqlite3_context_db_handle(ctx: *mut c_void) -> *mut c_void {
    if let Some(f) = sql_sym!(
        "sqlite3_context_db_handle",
        unsafe extern "C" fn(*mut c_void) -> *mut c_void
    ) {
        f(ctx)
    } else {
        std::ptr::null_mut()
    }
}

pub unsafe extern "win64" fn sqlite3_aggregate_context(
    ctx: *mut c_void,
    n_bytes: c_int,
) -> *mut c_void {
    if let Some(f) = sql_sym!(
        "sqlite3_aggregate_context",
        unsafe extern "C" fn(*mut c_void, c_int) -> *mut c_void
    ) {
        f(ctx, n_bytes)
    } else {
        std::ptr::null_mut()
    }
}

pub unsafe extern "win64" fn sqlite3_aggregate_count(ctx: *mut c_void) -> c_int {
    if let Some(f) = sql_sym!(
        "sqlite3_aggregate_count",
        unsafe extern "C" fn(*mut c_void) -> c_int
    ) {
        f(ctx)
    } else {
        0
    }
}

pub unsafe extern "win64" fn sqlite3_get_auxdata(ctx: *mut c_void, n: c_int) -> *mut c_void {
    if let Some(f) = sql_sym!(
        "sqlite3_get_auxdata",
        unsafe extern "C" fn(*mut c_void, c_int) -> *mut c_void
    ) {
        f(ctx, n)
    } else {
        std::ptr::null_mut()
    }
}

pub unsafe extern "win64" fn sqlite3_set_auxdata(
    ctx: *mut c_void,
    n: c_int,
    data: *mut c_void,
    x_delete: usize,
) {
    if let Some(f) = sql_sym!(
        "sqlite3_set_auxdata",
        unsafe extern "C" fn(*mut c_void, c_int, *mut c_void, usize)
    ) {
        let _ = x_delete;
        f(ctx, n, data, 0);
    }
}

pub unsafe extern "win64" fn sqlite3_value_type(val: *mut c_void) -> c_int {
    if let Some(f) = sql_sym!("sqlite3_value_type", unsafe extern "C" fn(*mut c_void) -> c_int) {
        f(val)
    } else {
        SQLITE_NULL
    }
}

pub unsafe extern "win64" fn sqlite3_value_numeric_type(val: *mut c_void) -> c_int {
    if let Some(f) = sql_sym!(
        "sqlite3_value_numeric_type",
        unsafe extern "C" fn(*mut c_void) -> c_int
    ) {
        f(val)
    } else {
        SQLITE_NULL
    }
}

pub unsafe extern "win64" fn sqlite3_value_int(val: *mut c_void) -> c_int {
    if let Some(f) = sql_sym!("sqlite3_value_int", unsafe extern "C" fn(*mut c_void) -> c_int) {
        f(val)
    } else {
        0
    }
}

pub unsafe extern "win64" fn sqlite3_value_int64(val: *mut c_void) -> i64 {
    if let Some(f) = sql_sym!("sqlite3_value_int64", unsafe extern "C" fn(*mut c_void) -> i64) {
        f(val)
    } else {
        0
    }
}

pub unsafe extern "win64" fn sqlite3_value_text(val: *mut c_void) -> *const u8 {
    if let Some(f) = sql_sym!(
        "sqlite3_value_text",
        unsafe extern "C" fn(*mut c_void) -> *const u8
    ) {
        f(val)
    } else {
        std::ptr::null()
    }
}

pub unsafe extern "win64" fn sqlite3_value_text16(val: *mut c_void) -> *const c_void {
    if let Some(f) = sql_sym!(
        "sqlite3_value_text16",
        unsafe extern "C" fn(*mut c_void) -> *const c_void
    ) {
        f(val)
    } else {
        std::ptr::null()
    }
}

pub unsafe extern "win64" fn sqlite3_value_text16le(val: *mut c_void) -> *const c_void {
    if let Some(f) = sql_sym!(
        "sqlite3_value_text16le",
        unsafe extern "C" fn(*mut c_void) -> *const c_void
    ) {
        f(val)
    } else {
        std::ptr::null()
    }
}

pub unsafe extern "win64" fn sqlite3_value_text16be(val: *mut c_void) -> *const c_void {
    if let Some(f) = sql_sym!(
        "sqlite3_value_text16be",
        unsafe extern "C" fn(*mut c_void) -> *const c_void
    ) {
        f(val)
    } else {
        std::ptr::null()
    }
}

pub unsafe extern "win64" fn sqlite3_value_blob(val: *mut c_void) -> *const c_void {
    if let Some(f) = sql_sym!(
        "sqlite3_value_blob",
        unsafe extern "C" fn(*mut c_void) -> *const c_void
    ) {
        f(val)
    } else {
        std::ptr::null()
    }
}

pub unsafe extern "win64" fn sqlite3_value_bytes(val: *mut c_void) -> c_int {
    if let Some(f) = sql_sym!(
        "sqlite3_value_bytes",
        unsafe extern "C" fn(*mut c_void) -> c_int
    ) {
        f(val)
    } else {
        0
    }
}

pub unsafe extern "win64" fn sqlite3_value_bytes16(val: *mut c_void) -> c_int {
    if let Some(f) = sql_sym!(
        "sqlite3_value_bytes16",
        unsafe extern "C" fn(*mut c_void) -> c_int
    ) {
        f(val)
    } else {
        0
    }
}

pub unsafe extern "win64" fn sqlite3_value_dup(val: *const c_void) -> *mut c_void {
    if let Some(f) = sql_sym!(
        "sqlite3_value_dup",
        unsafe extern "C" fn(*const c_void) -> *mut c_void
    ) {
        f(val)
    } else {
        std::ptr::null_mut()
    }
}

pub unsafe extern "win64" fn sqlite3_value_free(val: *mut c_void) {
    if let Some(f) = sql_sym!("sqlite3_value_free", unsafe extern "C" fn(*mut c_void)) {
        f(val);
    }
}

pub unsafe extern "win64" fn sqlite3_value_subtype(val: *mut c_void) -> u32 {
    if let Some(f) = sql_sym!(
        "sqlite3_value_subtype",
        unsafe extern "C" fn(*mut c_void) -> u32
    ) {
        f(val)
    } else {
        0
    }
}

pub unsafe extern "win64" fn sqlite3_value_pointer(
    val: *mut c_void,
    type_name: *const c_char,
) -> *mut c_void {
    if !mapped_sqlite_handle(val) || !readable_sqlite_text(type_name) {
        return std::ptr::null_mut();
    }
    let Some(get) = sql_sym!(
        "sqlite3_value_pointer",
        unsafe extern "C" fn(*mut c_void, *const c_char) -> *mut GuestPointer
    ) else {
        return std::ptr::null_mut();
    };
    get(val, GUEST_POINTER_TYPE.as_ptr())
        .as_ref()
        .filter(|owner| owner.name.as_c_str() == CStr::from_ptr(type_name))
        .map_or(std::ptr::null_mut(), |owner| owner.pointer)
}

pub unsafe extern "win64" fn sqlite3_value_frombind(val: *mut c_void) -> c_int {
    if let Some(f) = sql_sym!(
        "sqlite3_value_frombind",
        unsafe extern "C" fn(*mut c_void) -> c_int
    ) {
        f(val)
    } else {
        0
    }
}

pub unsafe extern "win64" fn sqlite3_value_nochange(val: *mut c_void) -> c_int {
    if let Some(f) = sql_sym!(
        "sqlite3_value_nochange",
        unsafe extern "C" fn(*mut c_void) -> c_int
    ) {
        f(val)
    } else {
        0
    }
}

pub unsafe extern "win64" fn sqlite3_value_encoding(val: *mut c_void) -> c_int {
    if let Some(f) = sql_sym!(
        "sqlite3_value_encoding",
        unsafe extern "C" fn(*mut c_void) -> c_int
    ) {
        f(val)
    } else {
        SQLITE_UTF8
    }
}

pub unsafe extern "win64" fn sqlite3_result_int(ctx: *mut c_void, val: c_int) {
    if let Some(f) = sql_sym!("sqlite3_result_int", unsafe extern "C" fn(*mut c_void, c_int)) {
        f(ctx, val);
    }
}

pub unsafe extern "win64" fn sqlite3_result_int64(ctx: *mut c_void, val: i64) {
    if let Some(f) = sql_sym!("sqlite3_result_int64", unsafe extern "C" fn(*mut c_void, i64)) {
        f(ctx, val);
    }
}

pub unsafe extern "win64" fn sqlite3_result_null(ctx: *mut c_void) {
    if let Some(f) = sql_sym!("sqlite3_result_null", unsafe extern "C" fn(*mut c_void)) {
        f(ctx);
    }
}

pub unsafe extern "win64" fn sqlite3_result_text(
    ctx: *mut c_void,
    val: *const c_char,
    n: c_int,
    destructor: usize,
) {
    values::send(ctx, val.cast(), n.into(), SQLITE_UTF8, destructor)
}

pub unsafe extern "win64" fn sqlite3_result_text16(
    ctx: *mut c_void,
    val: *const c_void,
    n: c_int,
    destructor: usize,
) {
    values::send(ctx, val, n.into(), SQLITE_UTF16, destructor)
}

pub unsafe extern "win64" fn sqlite3_result_text16le(
    ctx: *mut c_void,
    val: *const c_void,
    n: c_int,
    destructor: usize,
) {
    values::send(ctx, val, n.into(), SQLITE_UTF16LE, destructor)
}

pub unsafe extern "win64" fn sqlite3_result_text16be(
    ctx: *mut c_void,
    val: *const c_void,
    n: c_int,
    destructor: usize,
) {
    values::send(ctx, val, n.into(), SQLITE_UTF16BE, destructor)
}

pub unsafe extern "win64" fn sqlite3_result_text64(
    ctx: *mut c_void,
    val: *const c_char,
    n: u64,
    destructor: usize,
    encoding: u8,
) {
    values::send(ctx, val.cast(), values::Length::Bytes(n), encoding as c_int, destructor)
}

pub unsafe extern "win64" fn sqlite3_result_blob(
    ctx: *mut c_void,
    val: *const c_void,
    n: c_int,
    destructor: usize,
) {
    values::send(ctx, val, n.into(), values::BLOB, destructor)
}

pub unsafe extern "win64" fn sqlite3_result_blob64(
    ctx: *mut c_void,
    val: *const c_void,
    n: u64,
    destructor: usize,
) {
    values::send(ctx, val, values::Length::Bytes(n), values::BLOB, destructor)
}

pub unsafe extern "win64" fn sqlite3_result_zeroblob(ctx: *mut c_void, n: c_int) {
    if let Some(f) = sql_sym!(
        "sqlite3_result_zeroblob",
        unsafe extern "C" fn(*mut c_void, c_int)
    ) {
        f(ctx, n);
    }
}

pub unsafe extern "win64" fn sqlite3_result_zeroblob64(ctx: *mut c_void, n: u64) -> c_int {
    if let Some(f) = sql_sym!(
        "sqlite3_result_zeroblob64",
        unsafe extern "C" fn(*mut c_void, u64) -> c_int
    ) {
        f(ctx, n)
    } else {
        if !mapped_sqlite_handle(ctx) {
            return SQLITE_MISUSE;
        }
        let limit = sqlite3_limit(sqlite3_context_db_handle(ctx), 0, -1);
        if limit < 0 {
            return SQLITE_ERROR;
        }
        if n > limit as u64 {
            return SQLITE_TOOBIG;
        }
        let Some(send) = sql_sym!(
            "sqlite3_result_zeroblob",
            unsafe extern "C" fn(*mut c_void, c_int)
        ) else {
            return SQLITE_ERROR;
        };
        send(ctx, n as c_int);
        SQLITE_OK
    }
}

pub unsafe extern "win64" fn sqlite3_result_value(ctx: *mut c_void, val: *mut c_void) {
    if let Some(f) = sql_sym!(
        "sqlite3_result_value",
        unsafe extern "C" fn(*mut c_void, *mut c_void)
    ) {
        f(ctx, val);
    }
}

pub unsafe extern "win64" fn sqlite3_result_error(
    ctx: *mut c_void,
    msg: *const c_char,
    n: c_int,
) {
    values::error(ctx, msg.cast(), n, SQLITE_UTF8)
}

pub unsafe extern "win64" fn sqlite3_result_error16(
    ctx: *mut c_void,
    msg: *const c_void,
    n: c_int,
) {
    values::error(ctx, msg, n, SQLITE_UTF16)
}

pub unsafe extern "win64" fn sqlite3_result_error_code(ctx: *mut c_void, err_code: c_int) {
    if let Some(f) = sql_sym!(
        "sqlite3_result_error_code",
        unsafe extern "C" fn(*mut c_void, c_int)
    ) {
        f(ctx, err_code);
    }
}

pub unsafe extern "win64" fn sqlite3_result_error_nomem(ctx: *mut c_void) {
    if let Some(f) = sql_sym!(
        "sqlite3_result_error_nomem",
        unsafe extern "C" fn(*mut c_void)
    ) {
        f(ctx);
    }
}

pub unsafe extern "win64" fn sqlite3_result_error_toobig(ctx: *mut c_void) {
    if let Some(f) = sql_sym!(
        "sqlite3_result_error_toobig",
        unsafe extern "C" fn(*mut c_void)
    ) {
        f(ctx);
    }
}

pub unsafe extern "win64" fn sqlite3_result_subtype(ctx: *mut c_void, subtype: u32) {
    if let Some(f) = sql_sym!(
        "sqlite3_result_subtype",
        unsafe extern "C" fn(*mut c_void, u32)
    ) {
        f(ctx, subtype);
    }
}

pub unsafe extern "win64" fn sqlite3_result_pointer(
    ctx: *mut c_void,
    ptr: *mut c_void,
    type_name: *const c_char,
    destructor: usize,
) {
    let valid_context = mapped_sqlite_handle(ctx);
    let Some(owner) = GuestPointer::create(ptr, type_name, destructor) else {
        if valid_context {
            sqlite3_result_error_code(ctx, SQLITE_MISUSE);
        }
        return;
    };
    if !valid_context {
        GuestPointer::destroy(owner);
        return;
    }
    let Some(set) = sql_sym!(
        "sqlite3_result_pointer",
        unsafe extern "C" fn(
            *mut c_void,
            *mut GuestPointer,
            *const c_char,
            unsafe extern "C" fn(*mut GuestPointer),
        )
    ) else {
        GuestPointer::destroy(owner);
        sqlite3_result_error_code(ctx, SQLITE_ERROR);
        return;
    };
    set(ctx, owner, GUEST_POINTER_TYPE.as_ptr(), GuestPointer::destroy)
}

// ---------------------------------------------------------------------------
// Guest-callback hooks, custom collations, and custom SQL functions
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn sqlite3_busy_handler(
    db: *mut c_void,
    callback: usize,
    arg: *mut c_void,
) -> c_int {
    let Some(f) = sql_sym!(
        "sqlite3_busy_handler",
        unsafe extern "C" fn(
            *mut c_void,
            Option<unsafe extern "C" fn(*mut c_void, c_int) -> c_int>,
            *mut c_void,
        ) -> c_int
    ) else {
        return SQLITE_ERROR;
    };
    if db.is_null() {
        return SQLITE_MISUSE;
    }
    if callback == 0 {
        let rc = f(db, None, std::ptr::null_mut());
        let _ = set_db_hook(db, None, |e| &mut e.busy);
        return rc;
    }
    let hook = Box::new(GuestHook {
        guest_fn: callback,
        guest_arg: arg as usize,
    });
    let ptr = (&*hook as *const GuestHook) as *mut c_void;
    let rc = f(db, Some(busy_trampoline), ptr);
    if rc == SQLITE_OK {
        let _ = set_db_hook(db, Some(hook), |e| &mut e.busy);
    }
    rc
}

pub unsafe extern "win64" fn sqlite3_progress_handler(
    db: *mut c_void,
    n_ops: c_int,
    callback: usize,
    arg: *mut c_void,
) {
    let Some(f) = sql_sym!(
        "sqlite3_progress_handler",
        unsafe extern "C" fn(
            *mut c_void,
            c_int,
            Option<unsafe extern "C" fn(*mut c_void) -> c_int>,
            *mut c_void,
        )
    ) else {
        return;
    };
    if db.is_null() {
        return;
    }
    if callback == 0 || n_ops <= 0 {
        f(db, 0, None, std::ptr::null_mut());
        let _ = set_db_hook(db, None, |e| &mut e.progress);
        return;
    }
    let hook = Box::new(GuestHook {
        guest_fn: callback,
        guest_arg: arg as usize,
    });
    let ptr = (&*hook as *const GuestHook) as *mut c_void;
    f(db, n_ops, Some(progress_trampoline), ptr);
    let _ = set_db_hook(db, Some(hook), |e| &mut e.progress);
}

// Wine 12.0-rc2 dlls/winsqlite3/winsqlite3.spec, SQLite public-domain
// include/winsqlite/winsqlite3.h. Native SQLite owns this allocation from
// successful registration through replacement, cancellation or final close.
struct AutoVacuumHook {
    callback: usize,
    argument: usize,
    destroy: usize,
}

unsafe extern "C" fn vacuum_pages(
    client: *mut c_void,
    schema: *const c_char,
    pages: u32,
    free: u32,
    page_size: u32,
) -> u32 {
    let hook = &*client.cast::<AutoVacuumHook>();
    crate::call_guest8(
        hook.callback,
        hook.argument as u64,
        schema as u64,
        u64::from(pages),
        u64::from(free),
        u64::from(page_size),
        0,
        0,
        0,
    ) as u32
}

unsafe extern "C" fn destroy_vacuum_hook(client: *mut c_void) {
    if !client.is_null() {
        let hook = Box::from_raw(client.cast::<AutoVacuumHook>());
        if hook.destroy != 0 {
            crate::call_guest8(hook.destroy, hook.argument as u64, 0, 0, 0, 0, 0, 0, 0);
        }
    }
}

pub unsafe extern "win64" fn sqlite3_autovacuum_pages(
    db: *mut c_void,
    callback: usize,
    argument: *mut c_void,
    destroy: usize,
) -> c_int {
    if db.is_null() {
        return SQLITE_MISUSE;
    }
    type Vacuum = unsafe extern "C" fn(*mut c_void, *const c_char, u32, u32, u32) -> u32;
    type Destroy = unsafe extern "C" fn(*mut c_void);
    let Some(set) = sql_sym!(
        "sqlite3_autovacuum_pages",
        unsafe extern "C" fn(*mut c_void, Option<Vacuum>, *mut c_void, Option<Destroy>) -> c_int
    ) else {
        return SQLITE_ERROR;
    };
    if callback == 0 && destroy == 0 {
        return set(db, None, std::ptr::null_mut(), None);
    }
    let context = Box::into_raw(Box::new(AutoVacuumHook {
        callback,
        argument: argument as usize,
        destroy,
    }));
    let rc = set(
        db,
        if callback == 0 {
            None
        } else {
            Some(vacuum_pages)
        },
        context.cast(),
        Some(destroy_vacuum_hook),
    );
    if rc != SQLITE_OK {
        drop(Box::from_raw(context));
    }
    rc
}

// Wine 12.0-rc2 dlls/winsqlite3/winsqlite3.spec (Wine project authors,
// LGPL-2.1-or-later) and SQLite's public-domain winsqlite3.h. Trampolines
// and callback-scoped access to the native planner live in this module.
mod rtree;
mod vtab;

pub unsafe extern "win64" fn sqlite3_rtree_geometry_callback(
    db: *mut c_void,
    name: *const c_char,
    callback: usize,
    context: *mut c_void,
) -> c_int {
    rtree::register(db, name, callback, context, 0, true)
}

pub unsafe extern "win64" fn sqlite3_rtree_query_callback(
    db: *mut c_void,
    name: *const c_char,
    callback: usize,
    context: *mut c_void,
    destructor: usize,
) -> c_int {
    rtree::register(db, name, callback, context, destructor, false)
}

pub unsafe extern "win64" fn sqlite3_create_module(
    db: *mut c_void,
    name: *const c_char,
    module: *const c_void,
    aux: *mut c_void,
) -> c_int {
    vtab::register(db, name, module, aux, 0)
}

pub unsafe extern "win64" fn sqlite3_create_module_v2(
    db: *mut c_void,
    name: *const c_char,
    module: *const c_void,
    aux: *mut c_void,
    destructor: usize,
) -> c_int {
    vtab::register(db, name, module, aux, destructor)
}

pub unsafe extern "win64" fn sqlite3_declare_vtab(db: *mut c_void, sql: *const c_char) -> c_int {
    if !vtab::constructing(db) || !readable_sqlite_text(sql) {
        return SQLITE_MISUSE;
    }
    let Some(declare) = sql_sym!(
        "sqlite3_declare_vtab",
        unsafe extern "C" fn(*mut c_void, *const c_char) -> c_int
    ) else {
        return SQLITE_ERROR;
    };
    declare(db, sql)
}

pub unsafe extern "win64" fn sqlite3_vtab_config(db: *mut c_void, op: c_int, value: c_int) -> c_int {
    if !vtab::constructing(db) {
        return SQLITE_MISUSE;
    }
    let Some(configure) = sql_sym!(
        "sqlite3_vtab_config",
        unsafe extern "C" fn(*mut c_void, c_int, ...) -> c_int
    ) else {
        return SQLITE_ERROR;
    };
    // Only CONSTRAINT_SUPPORT takes an additional Win64 register argument.
    // Rebuild the variadic call using Darwin's native stack convention.
    match op {
        1 => configure(db, op, value),
        2..=4 => configure(db, op),
        _ => SQLITE_MISUSE,
    }
}

pub unsafe extern "win64" fn sqlite3_vtab_on_conflict(db: *mut c_void) -> c_int {
    if !vtab::updating(db) {
        return SQLITE_MISUSE;
    }
    let Some(get) = sql_sym!("sqlite3_vtab_on_conflict", unsafe extern "C" fn(*mut c_void) -> c_int)
    else {
        return SQLITE_MISUSE;
    };
    get(db)
}

pub unsafe extern "win64" fn sqlite3_vtab_nochange(ctx: *mut c_void) -> c_int {
    if !vtab::reading_column(ctx) {
        return 0;
    }
    let Some(get) = sql_sym!("sqlite3_vtab_nochange", unsafe extern "C" fn(*mut c_void) -> c_int)
    else {
        return 0;
    };
    get(ctx)
}

pub unsafe extern "win64" fn sqlite3_vtab_collation(info: *mut c_void, i: c_int) -> *const c_char {
    let Some(native) = vtab::planner(info, Some(i)) else {
        return std::ptr::null();
    };
    let Some(get) = sql_sym!(
        "sqlite3_vtab_collation",
        unsafe extern "C" fn(*mut c_void, c_int) -> *const c_char
    ) else {
        return std::ptr::null();
    };
    get(native, i)
}

pub unsafe extern "win64" fn sqlite3_vtab_distinct(info: *mut c_void) -> c_int {
    let Some(native) = vtab::planner(info, None) else {
        return 0;
    };
    let Some(get) = sql_sym!("sqlite3_vtab_distinct", unsafe extern "C" fn(*mut c_void) -> c_int)
    else {
        return 0;
    };
    get(native)
}

pub unsafe extern "win64" fn sqlite3_vtab_in(info: *mut c_void, i: c_int, handle: c_int) -> c_int {
    let Some(native) = vtab::planner(info, Some(i)) else {
        return 0;
    };
    let Some(set) = sql_sym!(
        "sqlite3_vtab_in",
        unsafe extern "C" fn(*mut c_void, c_int, c_int) -> c_int
    ) else {
        return 0;
    };
    set(native, i, handle)
}

pub unsafe extern "win64" fn sqlite3_vtab_in_first(
    value: *mut c_void,
    out: *mut *mut c_void,
) -> c_int {
    let first = sql_sym!(
        "sqlite3_vtab_in_first",
        unsafe extern "C" fn(*mut c_void, *mut *mut c_void) -> c_int
    );
    vtab::iterate(value, out, first)
}

pub unsafe extern "win64" fn sqlite3_vtab_in_next(
    value: *mut c_void,
    out: *mut *mut c_void,
) -> c_int {
    let next = sql_sym!(
        "sqlite3_vtab_in_next",
        unsafe extern "C" fn(*mut c_void, *mut *mut c_void) -> c_int
    );
    vtab::iterate(value, out, next)
}

pub unsafe extern "win64" fn sqlite3_vtab_rhs_value(
    info: *mut c_void,
    i: c_int,
    out: *mut *mut c_void,
) -> c_int {
    vtab::output(out, |aligned| {
        let Some(native) = vtab::planner(info, Some(i)) else {
            return SQLITE_MISUSE;
        };
        let Some(get) = sql_sym!(
            "sqlite3_vtab_rhs_value",
            unsafe extern "C" fn(*mut c_void, c_int, *mut *mut c_void) -> c_int
        ) else {
            return SQLITE_ERROR;
        };
        get(native, i, aligned)
    })
}

pub unsafe extern "win64" fn sqlite3_drop_modules(
    db: *mut c_void,
    keep: *const *const c_char,
) -> c_int {
    let _connection = match connections().registration(db) {
        Ok(pin) => pin,
        Err(rc) => return rc,
    };
    let Some(drop_modules) = sql_sym!(
        "sqlite3_drop_modules",
        unsafe extern "C" fn(*mut c_void, *const *const c_char) -> c_int
    ) else {
        return SQLITE_ERROR;
    };
    if keep.is_null() {
        return vtab::change_modules(db, || drop_modules(db, std::ptr::null()));
    }
    let mut names = Vec::new();
    loop {
        let next = keep.wrapping_add(names.len());
        if crate::kernel32::memory::inaccessible(next as usize, size_of::<*const c_char>(), false)
            .is_some()
        {
            return SQLITE_MISUSE;
        }
        let name = next.read_unaligned();
        if names.try_reserve(1).is_err() {
            return SQLITE_NOMEM;
        }
        names.push(name);
        if name.is_null() {
            break;
        }
        if !readable_sqlite_text(name) {
            return SQLITE_MISUSE;
        }
    }
    vtab::change_modules(db, || drop_modules(db, names.as_ptr()))
}

pub unsafe extern "win64" fn sqlite3_commit_hook(
    db: *mut c_void,
    callback: usize,
    arg: *mut c_void,
) -> *mut c_void {
    let Some(f) = sql_sym!(
        "sqlite3_commit_hook",
        unsafe extern "C" fn(
            *mut c_void,
            Option<unsafe extern "C" fn(*mut c_void) -> c_int>,
            *mut c_void,
        ) -> *mut c_void
    ) else {
        return std::ptr::null_mut();
    };
    if db.is_null() {
        return std::ptr::null_mut();
    }
    let new_hook = if callback == 0 {
        f(db, None, std::ptr::null_mut());
        None
    } else {
        let hook = Box::new(GuestHook {
            guest_fn: callback,
            guest_arg: arg as usize,
        });
        let ptr = (&*hook as *const GuestHook) as *mut c_void;
        f(db, Some(commit_trampoline), ptr);
        Some(hook)
    };
    let prev = set_db_hook(db, new_hook, |e| &mut e.commit);
    prev.map_or(std::ptr::null_mut(), |h| h.guest_arg as *mut c_void)
}

pub unsafe extern "win64" fn sqlite3_rollback_hook(
    db: *mut c_void,
    callback: usize,
    arg: *mut c_void,
) -> *mut c_void {
    let Some(f) = sql_sym!(
        "sqlite3_rollback_hook",
        unsafe extern "C" fn(
            *mut c_void,
            Option<unsafe extern "C" fn(*mut c_void)>,
            *mut c_void,
        ) -> *mut c_void
    ) else {
        return std::ptr::null_mut();
    };
    if db.is_null() {
        return std::ptr::null_mut();
    }
    let new_hook = if callback == 0 {
        f(db, None, std::ptr::null_mut());
        None
    } else {
        let hook = Box::new(GuestHook {
            guest_fn: callback,
            guest_arg: arg as usize,
        });
        let ptr = (&*hook as *const GuestHook) as *mut c_void;
        f(db, Some(rollback_trampoline), ptr);
        Some(hook)
    };
    let prev = set_db_hook(db, new_hook, |e| &mut e.rollback);
    prev.map_or(std::ptr::null_mut(), |h| h.guest_arg as *mut c_void)
}

pub unsafe extern "win64" fn sqlite3_update_hook(
    db: *mut c_void,
    callback: usize,
    arg: *mut c_void,
) -> *mut c_void {
    let Some(f) = sql_sym!(
        "sqlite3_update_hook",
        unsafe extern "C" fn(
            *mut c_void,
            Option<unsafe extern "C" fn(*mut c_void, c_int, *const c_char, *const c_char, i64)>,
            *mut c_void,
        ) -> *mut c_void
    ) else {
        return std::ptr::null_mut();
    };
    if db.is_null() {
        return std::ptr::null_mut();
    }
    let new_hook = if callback == 0 {
        f(db, None, std::ptr::null_mut());
        None
    } else {
        let hook = Box::new(GuestHook {
            guest_fn: callback,
            guest_arg: arg as usize,
        });
        let ptr = (&*hook as *const GuestHook) as *mut c_void;
        f(db, Some(update_trampoline), ptr);
        Some(hook)
    };
    let prev = set_db_hook(db, new_hook, |e| &mut e.update);
    prev.map_or(std::ptr::null_mut(), |h| h.guest_arg as *mut c_void)
}

pub unsafe extern "win64" fn sqlite3_trace(
    db: *mut c_void,
    callback: usize,
    arg: *mut c_void,
) -> *mut c_void {
    let Some(f) = sql_sym!(
        "sqlite3_trace",
        unsafe extern "C" fn(
            *mut c_void,
            Option<unsafe extern "C" fn(*mut c_void, *const c_char)>,
            *mut c_void,
        ) -> *mut c_void
    ) else {
        return std::ptr::null_mut();
    };
    if db.is_null() {
        return std::ptr::null_mut();
    }
    let new_hook = if callback == 0 {
        f(db, None, std::ptr::null_mut());
        None
    } else {
        let hook = Box::new(GuestHook {
            guest_fn: callback,
            guest_arg: arg as usize,
        });
        let ptr = (&*hook as *const GuestHook) as *mut c_void;
        f(db, Some(trace_trampoline), ptr);
        Some(hook)
    };
    let prev = set_db_hook(db, new_hook, |e| &mut e.trace);
    prev.map_or(std::ptr::null_mut(), |h| h.guest_arg as *mut c_void)
}

pub unsafe extern "win64" fn sqlite3_trace_v2(
    db: *mut c_void,
    mask: u32,
    callback: usize,
    arg: *mut c_void,
) -> c_int {
    let Some(f) = sql_sym!(
        "sqlite3_trace_v2",
        unsafe extern "C" fn(
            *mut c_void,
            u32,
            Option<unsafe extern "C" fn(u32, *mut c_void, *mut c_void, *mut c_void) -> c_int>,
            *mut c_void,
        ) -> c_int
    ) else {
        return SQLITE_ERROR;
    };
    if db.is_null() {
        return SQLITE_MISUSE;
    }
    if callback == 0 || mask == 0 {
        let rc = f(db, 0, None, std::ptr::null_mut());
        let _ = set_db_hook(db, None, |e| &mut e.trace);
        return rc;
    }
    let hook = Box::new(GuestHook {
        guest_fn: callback,
        guest_arg: arg as usize,
    });
    let ptr = (&*hook as *const GuestHook) as *mut c_void;
    let rc = f(db, mask, Some(trace_v2_trampoline), ptr);
    if rc == SQLITE_OK {
        let _ = set_db_hook(db, Some(hook), |e| &mut e.trace);
    }
    rc
}

pub unsafe extern "win64" fn sqlite3_profile(
    db: *mut c_void,
    callback: usize,
    arg: *mut c_void,
) -> *mut c_void {
    let Some(f) = sql_sym!(
        "sqlite3_profile",
        unsafe extern "C" fn(
            *mut c_void,
            Option<unsafe extern "C" fn(*mut c_void, *const c_char, u64)>,
            *mut c_void,
        ) -> *mut c_void
    ) else {
        return std::ptr::null_mut();
    };
    if db.is_null() {
        return std::ptr::null_mut();
    }
    let new_hook = if callback == 0 {
        f(db, None, std::ptr::null_mut());
        None
    } else {
        let hook = Box::new(GuestHook {
            guest_fn: callback,
            guest_arg: arg as usize,
        });
        let ptr = (&*hook as *const GuestHook) as *mut c_void;
        f(db, Some(profile_trampoline), ptr);
        Some(hook)
    };
    let prev = set_db_hook(db, new_hook, |e| &mut e.profile);
    prev.map_or(std::ptr::null_mut(), |h| h.guest_arg as *mut c_void)
}

pub unsafe extern "win64" fn sqlite3_set_authorizer(
    db: *mut c_void,
    callback: usize,
    arg: *mut c_void,
) -> c_int {
    let Some(f) = sql_sym!(
        "sqlite3_set_authorizer",
        unsafe extern "C" fn(
            *mut c_void,
            Option<
                unsafe extern "C" fn(
                    *mut c_void,
                    c_int,
                    *const c_char,
                    *const c_char,
                    *const c_char,
                    *const c_char,
                ) -> c_int,
            >,
            *mut c_void,
        ) -> c_int
    ) else {
        return SQLITE_ERROR;
    };
    if db.is_null() {
        return SQLITE_MISUSE;
    }
    if callback == 0 {
        let rc = f(db, None, std::ptr::null_mut());
        let _ = set_db_hook(db, None, |e| &mut e.authorizer);
        return rc;
    }
    let hook = Box::new(GuestHook {
        guest_fn: callback,
        guest_arg: arg as usize,
    });
    let ptr = (&*hook as *const GuestHook) as *mut c_void;
    let rc = f(db, Some(authorizer_trampoline), ptr);
    if rc == SQLITE_OK {
        let _ = set_db_hook(db, Some(hook), |e| &mut e.authorizer);
    }
    rc
}

pub unsafe extern "win64" fn sqlite3_wal_hook(
    db: *mut c_void,
    callback: usize,
    arg: *mut c_void,
) -> *mut c_void {
    let Some(f) = sql_sym!(
        "sqlite3_wal_hook",
        unsafe extern "C" fn(
            *mut c_void,
            Option<unsafe extern "C" fn(*mut c_void, *mut c_void, *const c_char, c_int) -> c_int>,
            *mut c_void,
        ) -> *mut c_void
    ) else {
        return std::ptr::null_mut();
    };
    if db.is_null() {
        return std::ptr::null_mut();
    }
    let new_hook = if callback == 0 {
        f(db, None, std::ptr::null_mut());
        None
    } else {
        let hook = Box::new(GuestHook {
            guest_fn: callback,
            guest_arg: arg as usize,
        });
        let ptr = (&*hook as *const GuestHook) as *mut c_void;
        f(db, Some(wal_trampoline), ptr);
        Some(hook)
    };
    let prev = set_db_hook(db, new_hook, |e| &mut e.wal);
    prev.map_or(std::ptr::null_mut(), |h| h.guest_arg as *mut c_void)
}

pub unsafe extern "win64" fn sqlite3_collation_needed(
    db: *mut c_void,
    arg: *mut c_void,
    callback: usize,
) -> c_int {
    let Some(f) = sql_sym!(
        "sqlite3_collation_needed",
        unsafe extern "C" fn(
            *mut c_void,
            *mut c_void,
            Option<unsafe extern "C" fn(*mut c_void, *mut c_void, c_int, *const c_void)>,
        ) -> c_int
    ) else {
        return SQLITE_ERROR;
    };
    if db.is_null() {
        return SQLITE_MISUSE;
    }
    if callback == 0 {
        let rc = f(db, std::ptr::null_mut(), None);
        let _ = set_db_hook(db, None, |e| &mut e.collation_needed);
        return rc;
    }
    let hook = Box::new(GuestHook {
        guest_fn: callback,
        guest_arg: arg as usize,
    });
    let ptr = (&*hook as *const GuestHook) as *mut c_void;
    let rc = f(db, ptr, Some(collation_needed_trampoline));
    if rc == SQLITE_OK {
        let _ = set_db_hook(db, Some(hook), |e| &mut e.collation_needed);
    }
    rc
}

pub unsafe extern "win64" fn sqlite3_collation_needed16(
    db: *mut c_void,
    arg: *mut c_void,
    callback: usize,
) -> c_int {
    let Some(f) = sql_sym!(
        "sqlite3_collation_needed16",
        unsafe extern "C" fn(
            *mut c_void,
            *mut c_void,
            Option<unsafe extern "C" fn(*mut c_void, *mut c_void, c_int, *const c_void)>,
        ) -> c_int
    ) else {
        return SQLITE_ERROR;
    };
    if db.is_null() {
        return SQLITE_MISUSE;
    }
    if callback == 0 {
        let rc = f(db, std::ptr::null_mut(), None);
        let _ = set_db_hook(db, None, |e| &mut e.collation_needed);
        return rc;
    }
    let hook = Box::new(GuestHook {
        guest_fn: callback,
        guest_arg: arg as usize,
    });
    let ptr = (&*hook as *const GuestHook) as *mut c_void;
    let rc = f(db, ptr, Some(collation_needed_trampoline));
    if rc == SQLITE_OK {
        let _ = set_db_hook(db, Some(hook), |e| &mut e.collation_needed);
    }
    rc
}

pub unsafe extern "win64" fn sqlite3_create_collation_v2(
    db: *mut c_void,
    z_name: *const c_char,
    text_rep: c_int,
    p_arg: *mut c_void,
    x_compare: usize,
    x_destroy: usize,
) -> c_int {
    let Some(f) = sql_sym!(
        "sqlite3_create_collation_v2",
        unsafe extern "C" fn(
            *mut c_void,
            *const c_char,
            c_int,
            *mut c_void,
            Option<
                unsafe extern "C" fn(*mut c_void, c_int, *const c_void, c_int, *const c_void) -> c_int,
            >,
            Option<unsafe extern "C" fn(*mut c_void)>,
        ) -> c_int
    ) else {
        return SQLITE_ERROR;
    };
    if x_compare == 0 {
        return f(db, z_name, text_rep, std::ptr::null_mut(), None, None);
    }
    let ctx = Box::into_raw(Box::new(GuestCollationCtx {
        x_compare,
        x_destroy,
        guest_arg: p_arg as usize,
    }));
    let rc = f(
        db,
        z_name,
        text_rep,
        ctx as *mut c_void,
        Some(collation_compare_trampoline),
        Some(collation_destroy_trampoline),
    );
    if rc != SQLITE_OK {
        // SQLite invokes xDestroy on failure for sqlite3_create_collation_v2 only if needed;
        // if db was null it does not invoke it, so guard cleanly.
        if db.is_null() {
            drop(Box::from_raw(ctx));
        }
    }
    rc
}

pub unsafe extern "win64" fn sqlite3_create_collation(
    db: *mut c_void,
    z_name: *const c_char,
    text_rep: c_int,
    p_arg: *mut c_void,
    x_compare: usize,
) -> c_int {
    sqlite3_create_collation_v2(db, z_name, text_rep, p_arg, x_compare, 0)
}

pub unsafe extern "win64" fn sqlite3_create_collation16(
    db: *mut c_void,
    z_name: *const c_void,
    text_rep: c_int,
    p_arg: *mut c_void,
    x_compare: usize,
) -> c_int {
    if z_name.is_null() {
        return SQLITE_MISUSE;
    }
    let name_utf8 = to_cstring_lossy(&read_wide_z(z_name as *const u16, 4096));
    sqlite3_create_collation_v2(db, name_utf8.as_ptr(), text_rep, p_arg, x_compare, 0)
}

pub unsafe extern "win64" fn sqlite3_create_function_v2(
    db: *mut c_void,
    z_func_name: *const c_char,
    n_arg: c_int,
    text_rep: c_int,
    p_app: *mut c_void,
    x_func: usize,
    x_step: usize,
    x_final: usize,
    x_destroy: usize,
) -> c_int {
    let Some(f) = sql_sym!(
        "sqlite3_create_function_v2",
        unsafe extern "C" fn(
            *mut c_void,
            *const c_char,
            c_int,
            c_int,
            *mut c_void,
            Option<unsafe extern "C" fn(*mut c_void, c_int, *mut *mut c_void)>,
            Option<unsafe extern "C" fn(*mut c_void, c_int, *mut *mut c_void)>,
            Option<unsafe extern "C" fn(*mut c_void)>,
            Option<unsafe extern "C" fn(*mut c_void)>,
        ) -> c_int
    ) else {
        return SQLITE_ERROR;
    };
    if x_func == 0 && x_step == 0 && x_final == 0 {
        return f(
            db,
            z_func_name,
            n_arg,
            text_rep,
            std::ptr::null_mut(),
            None,
            None,
            None,
            None,
        );
    }
    let ctx = Box::into_raw(Box::new(GuestFuncCtx {
        x_func,
        x_step,
        x_final,
        x_value: 0,
        x_inverse: 0,
        x_destroy,
        guest_arg: p_app as usize,
    }));
    let rc = f(
        db,
        z_func_name,
        n_arg,
        text_rep,
        ctx as *mut c_void,
        (x_func != 0).then_some(func_scalar_trampoline),
        (x_step != 0).then_some(func_step_trampoline),
        (x_final != 0).then_some(func_final_trampoline),
        Some(func_destroy_trampoline),
    );
    if rc != SQLITE_OK && db.is_null() {
        drop(Box::from_raw(ctx));
    }
    rc
}

pub unsafe extern "win64" fn sqlite3_create_function(
    db: *mut c_void,
    z_func_name: *const c_char,
    n_arg: c_int,
    text_rep: c_int,
    p_app: *mut c_void,
    x_func: usize,
    x_step: usize,
    x_final: usize,
) -> c_int {
    sqlite3_create_function_v2(
        db,
        z_func_name,
        n_arg,
        text_rep,
        p_app,
        x_func,
        x_step,
        x_final,
        0,
    )
}

pub unsafe extern "win64" fn sqlite3_create_function16(
    db: *mut c_void,
    z_func_name: *const c_void,
    n_arg: c_int,
    text_rep: c_int,
    p_app: *mut c_void,
    x_func: usize,
    x_step: usize,
    x_final: usize,
) -> c_int {
    if z_func_name.is_null() {
        return SQLITE_MISUSE;
    }
    let name_utf8 = to_cstring_lossy(&read_wide_z(z_func_name as *const u16, 4096));
    sqlite3_create_function_v2(
        db,
        name_utf8.as_ptr(),
        n_arg,
        text_rep,
        p_app,
        x_func,
        x_step,
        x_final,
        0,
    )
}

pub unsafe extern "win64" fn sqlite3_create_window_function(
    db: *mut c_void,
    z_func_name: *const c_char,
    n_arg: c_int,
    text_rep: c_int,
    p_app: *mut c_void,
    x_step: usize,
    x_final: usize,
    x_value: usize,
    x_inverse: usize,
    x_destroy: usize,
) -> c_int {
    let Some(f) = sql_sym!(
        "sqlite3_create_window_function",
        unsafe extern "C" fn(
            *mut c_void,
            *const c_char,
            c_int,
            c_int,
            *mut c_void,
            Option<unsafe extern "C" fn(*mut c_void, c_int, *mut *mut c_void)>,
            Option<unsafe extern "C" fn(*mut c_void)>,
            Option<unsafe extern "C" fn(*mut c_void)>,
            Option<unsafe extern "C" fn(*mut c_void, c_int, *mut *mut c_void)>,
            Option<unsafe extern "C" fn(*mut c_void)>,
        ) -> c_int
    ) else {
        return SQLITE_ERROR;
    };
    let ctx = Box::into_raw(Box::new(GuestFuncCtx {
        x_func: 0,
        x_step,
        x_final,
        x_value,
        x_inverse,
        x_destroy,
        guest_arg: p_app as usize,
    }));
    let rc = f(
        db,
        z_func_name,
        n_arg,
        text_rep,
        ctx as *mut c_void,
        (x_step != 0).then_some(func_step_trampoline),
        (x_final != 0).then_some(func_final_trampoline),
        (x_value != 0).then_some(func_value_trampoline),
        (x_inverse != 0).then_some(func_inverse_trampoline),
        Some(func_destroy_trampoline),
    );
    if rc != SQLITE_OK && db.is_null() {
        drop(Box::from_raw(ctx));
    }
    rc
}

pub unsafe extern "win64" fn sqlite3_overload_function(
    db: *mut c_void,
    z_func_name: *const c_char,
    n_arg: c_int,
) -> c_int {
    if let Some(f) = sql_sym!(
        "sqlite3_overload_function",
        unsafe extern "C" fn(*mut c_void, *const c_char, c_int) -> c_int
    ) {
        f(db, z_func_name, n_arg)
    } else {
        SQLITE_ERROR
    }
}

pub unsafe extern "win64" fn sqlite3_enable_load_extension(
    _db: *mut c_void,
    _onoff: c_int,
) -> c_int {
    // Loading foreign Windows DLL extensions into native libsqlite3 is not supported.
    SQLITE_ERROR
}

pub unsafe extern "win64" fn sqlite3_load_extension(
    _db: *mut c_void,
    _z_file: *const c_char,
    _z_proc: *const c_char,
    pz_err_msg: *mut *mut c_char,
) -> c_int {
    if !pz_err_msg.is_null() {
        std::ptr::write_unaligned(
            pz_err_msg,
            alloc_sqlite_cstring("sqlite3 extension loading is disabled"),
        );
    }
    SQLITE_ERROR
}

pub unsafe extern "win64" fn sqlite3_file_control(
    db: *mut c_void,
    z_db_name: *const c_char,
    op: c_int,
    arg: *mut c_void,
) -> c_int {
    let _lease = match connections().registration(db) {
        Ok(lease) => lease,
        Err(rc) => return rc,
    };
    let Some(f) = sql_sym!(
        "sqlite3_file_control",
        unsafe extern "C" fn(*mut c_void, *const c_char, c_int, *mut c_void) -> c_int
    ) else {
        return SQLITE_NOTFOUND;
    };
    // SQLITE_FCNTL_FILE_POINTER, VFS_POINTER and JOURNAL_POINTER.
    if matches!(op, 7 | 27 | 28) {
        if arg.is_null() || crate::kernel32::memory::inaccessible(arg as usize, 8, true).is_some() {
            return SQLITE_MISUSE;
        }
        let mut native: *mut c_void = std::ptr::null_mut();
        let rc = f(db, z_db_name, op, std::ptr::addr_of_mut!(native).cast());
        if rc != SQLITE_OK {
            return rc;
        }
        return match vfs::project_pointer(db, op, native) {
            Ok(ptr) => {
                arg.cast::<*mut c_void>().write_unaligned(ptr);
                SQLITE_OK
            }
            Err(code) => code,
        };
    }
    f(db, z_db_name, op, arg)
}

pub unsafe extern "win64" fn sqlite3_vfs_find(z_vfs_name: *const c_char) -> *mut c_void {
    vfs::find(z_vfs_name)
}

pub unsafe extern "win64" fn sqlite3_vfs_register(vfs: *mut c_void, make_default: c_int) -> c_int {
    vfs::register(vfs, make_default)
}

pub unsafe extern "win64" fn sqlite3_vfs_unregister(vfs: *mut c_void) -> c_int {
    vfs::unregister(vfs)
}

pub unsafe extern "win64" fn sqlite3_database_file_object(name: *const c_char) -> *mut c_void {
    vfs::database_file_object(name)
}

// ---------------------------------------------------------------------------
// Win32-specific SQLite3 helpers (`sqlite3_win32_*`)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn sqlite3_win32_is_nt() -> c_int {
    1
}

pub unsafe extern "win64" fn sqlite3_win32_sleep(ms: u32) {
    if ms > 0 {
        std::thread::sleep(std::time::Duration::from_millis(ms as u64));
    }
}

pub unsafe extern "win64" fn sqlite3_win32_mbcs_to_utf8(z_filename: *const c_char) -> *mut c_char {
    sqlite3_win32_mbcs_to_utf8_v2(z_filename, 0)
}

pub unsafe extern "win64" fn sqlite3_win32_mbcs_to_utf8_v2(
    z_filename: *const c_char,
    use_utf8: c_int,
) -> *mut c_char {
    if z_filename.is_null() {
        return std::ptr::null_mut();
    }
    let bytes = read_ansi_bytes_z(z_filename as *const u8, 1024 * 1024);
    let s = if use_utf8 != 0 {
        String::from_utf8_lossy(&bytes).into_owned()
    } else {
        decode_cp(crate::strings::ACP, &bytes)
            .unwrap_or_else(|_| String::from_utf8_lossy(&bytes).into_owned())
    };
    alloc_sqlite_cstring(&s)
}

pub unsafe extern "win64" fn sqlite3_win32_utf8_to_mbcs(z_filename: *const c_char) -> *mut c_char {
    sqlite3_win32_utf8_to_mbcs_v2(z_filename, 0)
}

pub unsafe extern "win64" fn sqlite3_win32_utf8_to_mbcs_v2(
    z_filename: *const c_char,
    use_utf8: c_int,
) -> *mut c_char {
    if z_filename.is_null() {
        return std::ptr::null_mut();
    }
    let s = read_ansi_z(z_filename as *const u8, 1024 * 1024);
    let out_bytes = if use_utf8 != 0 {
        s.into_bytes()
    } else {
        encode_cp(crate::strings::ACP, &s)
    };
    let p = sqlite3_malloc((out_bytes.len() + 1) as c_int) as *mut u8;
    if p.is_null() {
        return std::ptr::null_mut();
    }
    if !out_bytes.is_empty() {
        std::ptr::copy_nonoverlapping(out_bytes.as_ptr(), p, out_bytes.len());
    }
    std::ptr::write_unaligned(p.add(out_bytes.len()), 0u8);
    p as *mut c_char
}

pub unsafe extern "win64" fn sqlite3_win32_unicode_to_utf8(
    z_wide: *const u16,
) -> *mut c_char {
    if z_wide.is_null() {
        return std::ptr::null_mut();
    }
    let s = read_wide_z(z_wide, 1024 * 1024);
    alloc_sqlite_cstring(&s)
}

pub unsafe extern "win64" fn sqlite3_win32_utf8_to_unicode(
    z_utf8: *const c_char,
) -> *mut u16 {
    if z_utf8.is_null() {
        return std::ptr::null_mut();
    }
    let s = read_ansi_z(z_utf8 as *const u8, 1024 * 1024);
    let wide = to_wide_z(&s);
    let byte_len = wide.len() * 2;
    let p = sqlite3_malloc(byte_len as c_int) as *mut u16;
    if p.is_null() {
        return std::ptr::null_mut();
    }
    for (i, &u) in wide.iter().enumerate() {
        std::ptr::write_unaligned(p.add(i), u);
    }
    p
}

pub unsafe extern "win64" fn sqlite3_win32_set_directory8(
    dir_type: u32,
    z_value: *const c_char,
) -> c_int {
    let slot = match dir_type {
        1 => &SQLITE3_DATA_DIRECTORY,
        2 => &SQLITE3_TEMP_DIRECTORY,
        _ => return SQLITE_ERROR,
    };
    let new_ptr = if z_value.is_null() {
        std::ptr::null_mut()
    } else {
        let s = read_ansi_z(z_value as *const u8, 64 * 1024);
        alloc_sqlite_cstring(&s)
    };
    allocations::relinquish(new_ptr);
    let old = slot.swap(new_ptr, Ordering::AcqRel);
    if !old.is_null() {
        sqlite3_free(old as *mut c_void);
    }
    SQLITE_OK
}

pub unsafe extern "win64" fn sqlite3_win32_set_directory16(
    dir_type: u32,
    z_value: *const u16,
) -> c_int {
    if z_value.is_null() {
        return sqlite3_win32_set_directory8(dir_type, std::ptr::null());
    }
    let s = read_wide_z(z_value, 64 * 1024);
    let cs = to_cstring_lossy(&s);
    sqlite3_win32_set_directory8(dir_type, cs.as_ptr())
}

pub unsafe extern "win64" fn sqlite3_win32_set_directory(
    dir_type: u32,
    z_value: *mut c_void,
) -> c_int {
    sqlite3_win32_set_directory16(dir_type, z_value as *const u16)
}

pub unsafe extern "win64" fn sqlite3_win32_write_debug(z_buf: *const c_char, n_buf: c_int) {
    if z_buf.is_null() || n_buf == 0 {
        return;
    }
    let msg = if n_buf < 0 {
        read_ansi_z(z_buf as *const u8, 4096)
    } else {
        let n = (n_buf as usize).min(4096);
        let mut bytes = Vec::with_capacity(n);
        for i in 0..n {
            bytes.push(std::ptr::read_unaligned((z_buf as *const u8).add(i)));
        }
        String::from_utf8_lossy(&bytes).into_owned()
    };
    log::debug!("winsqlite3: {msg}");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(not(target_arch = "x86_64"))]
    #[test]
    fn sqlite3_formats_entire_unaligned_guest_argument_window() {
        unsafe {
            let fmt = c"%*.*f:%d:%d:%d:%d:%d:%d:%d:%d:%d:%d";
            let mut frame = [0xa5u8; 14 * 8 + 2];
            let base = frame.as_mut_ptr().add(1).cast::<u64>();
            for i in 4..14 {
                base.add(i).write_unaligned(i as u64 - 3);
            }
            let regs = [fmt.as_ptr() as u64, 6, 2, 3.25f64.to_bits()];
            let lo = base as u64;
            let slots = PrintSlots::from_window(&regs, 1, lo, lo + 14 * 8);
            let text = sqlite_format_alloc(fmt.as_ptr(), slots);
            assert!(!text.is_null());
            assert_eq!(CStr::from_ptr(text), c"  3.25:1:2:3:4:5:6:7:8:9:10");
            sqlite3_free(text.cast());
            let short = PrintSlots::from_window(&regs, 1, lo, lo + 13 * 8);
            assert!(sqlite_format_alloc(fmt.as_ptr(), short).is_null());
            assert_eq!((frame[0], frame[frame.len() - 1]), (0xa5, 0xa5));
        }
    }

    #[test]
    fn sqlite3_formats_win64_slots_without_host_va_list_assumptions() {
        unsafe {
            let mut destination = [0xa5u8; 6];
            let mut raw = [0u8; 8 * 9 + 1];
            let slots = raw.as_mut_ptr().add(1).cast::<u64>();
            for (i, word) in [
                c"Renée's".as_ptr() as u64,
                6,
                2,
                3.25f64.to_bits(),
                u64::MAX,
                u32::MAX as u64,
                0x2a,
                c"a\"b".as_ptr() as u64,
                destination.as_mut_ptr().add(1) as u64,
            ]
            .into_iter()
            .enumerate()
            {
                slots.add(i).write_unaligned(word);
            }
            let result = sqlite3_vmprintf(c"é=%Q:%*.*f %llu %ld 0x%04x %w!%% %n".as_ptr(), slots);
            assert!(!result.is_null());
            let expected = "é='Renée''s':  3.25 18446744073709551615 -1 0x002a a\"\"b!% ";
            assert_eq!(CStr::from_ptr(result).to_str().unwrap(), expected);
            assert_eq!(
                destination.as_ptr().add(1).cast::<i32>().read_unaligned(),
                expected.len() as i32
            );
            assert_eq!((destination[0], destination[5]), (0xa5, 0xa5));
            sqlite3_free(result.cast());
            let mut short = [0xccu8; 6];
            let out = short.as_mut_ptr().add(1).cast::<c_char>();
            assert_eq!(sqlite3_vsnprintf(4, out, c"%s".as_ptr(), slots), out);
            assert_eq!(short, [0xcc, b'R', b'e', b'n', 0, 0xcc]);
            assert_eq!(
                sqlite3_vsnprintf(0, out, c"other".as_ptr(), std::ptr::null()),
                out
            );
            assert_eq!(short[1], b'R');
            let b = sqlite3_str_new(std::ptr::null_mut());
            sqlite3_str_appendf(b, c"%04d:".as_ptr(), 7, 0, 0, 0, 0, 0);
            sqlite3_str_vappendf(b, c"%Q".as_ptr(), slots);
            let final_result = sqlite3_str_finish(b);
            assert!(!final_result.is_null());
            assert_eq!(CStr::from_ptr(final_result), c"0007:'Renée''s'");
            sqlite3_free(final_result.cast());
            let empty = sqlite3_vmprintf(c"".as_ptr(), std::ptr::null());
            assert!(!empty.is_null());
            assert_eq!(CStr::from_ptr(empty), c"");
            sqlite3_free(empty.cast());
        }
    }

    #[test]
    fn sqlite3_filename_owns_unaligned_uri_pairs() {
        unsafe {
            let mut params = [0u8; 33];
            let p = params.as_mut_ptr().add(1).cast::<*const c_char>();
            for (i, part) in [c"mode", c"memory", c"level", c"42"].iter().enumerate() {
                p.add(i).write_unaligned(part.as_ptr());
            }
            let name = c"metadata.db".as_ptr();
            let journal = c"journal".as_ptr();
            let wal = c"wal".as_ptr();
            assert!(sqlite3_create_filename(name, journal, wal, -1, p).is_null());
            let overflow = (usize::MAX - 4) as *const *const c_char;
            assert!(sqlite3_create_filename(name, journal, wal, 1, overflow).is_null());
            assert!(sqlite3_create_filename(name, journal, wal, i32::MAX / 2, overflow).is_null());
            assert!(sqlite3_create_filename(name, journal, wal, 1, std::ptr::null()).is_null());
            let file = sqlite3_create_filename(name, journal, wal, 2, p);
            assert!(!file.is_null());
            p.write_unaligned(std::ptr::null());
            assert!(sqlite3_create_filename(name, journal, wal, 1, p).is_null());
            assert_eq!(CStr::from_ptr(sqlite3_filename_database(file)), c"metadata.db");
            assert_eq!(CStr::from_ptr(sqlite3_filename_journal(file)), c"journal");
            assert_eq!(CStr::from_ptr(sqlite3_filename_wal(file)), c"wal");
            assert_eq!(CStr::from_ptr(sqlite3_uri_key(file, 0)), c"mode");
            assert_eq!(CStr::from_ptr(sqlite3_uri_parameter(file, c"mode".as_ptr())), c"memory");
            assert_eq!(sqlite3_uri_int64(file, c"level".as_ptr(), -1), 42);
            assert!(sqlite3_uri_key(file, 2).is_null());
            sqlite3_free_filename(file);
            sqlite3_free_filename(std::ptr::null());
        }
    }

    #[test]
    fn sqlite3_named_client_data_destroyed_once_on_replace_remove_and_close() {
        use std::sync::atomic::AtomicUsize;
        unsafe extern "win64" fn destroy(arg: *mut c_void) {
            (*(arg as *const AtomicUsize)).fetch_add(1, Ordering::Relaxed);
        }
        unsafe {
            let mut db = std::ptr::null_mut();
            assert_eq!(sqlite3_open(c":memory:".as_ptr(), &mut db), SQLITE_OK);
            if sqlite3_libversion_number() >= 3_044_000 {
                let callback = destroy as *const () as usize;
                crate::register_native_va(callback as u64, callback);
                let hits = AtomicUsize::new(0);
                let value = std::ptr::from_ref(&hits).cast_mut().cast::<c_void>();
                let key = c"Key".as_ptr();
                assert_eq!(sqlite3_set_clientdata(db, key, value, callback), SQLITE_OK);
                assert_eq!(sqlite3_get_clientdata(db, key), value);
                assert!(sqlite3_get_clientdata(db, c"key".as_ptr()).is_null());
                assert_eq!(sqlite3_set_clientdata(db, key, value, callback), SQLITE_OK);
                assert_eq!(hits.load(Ordering::Relaxed), 1);
                assert_eq!(sqlite3_set_clientdata(db, key, std::ptr::null_mut(), callback), SQLITE_OK);
                assert!(sqlite3_get_clientdata(db, key).is_null());
                assert_eq!(hits.load(Ordering::Relaxed), 2);
                assert_eq!(sqlite3_set_clientdata(db, key, value, callback), SQLITE_OK);
                let mut stmt = std::ptr::null_mut();
                assert_eq!(sqlite3_prepare_v2(db, c"SELECT 1".as_ptr(), -1, &mut stmt, std::ptr::null_mut()), SQLITE_OK);
                assert_eq!(hits.load(Ordering::Relaxed), 2);
                // SQLite may destroy clientdata at close_v2 even while the
                // prepared statement keeps the rest of the connection alive.
                assert_eq!(sqlite3_close_v2(db), SQLITE_OK);
                assert_eq!(sqlite3_finalize(stmt), SQLITE_OK);
                assert_eq!(hits.load(Ordering::Relaxed), 3);
            } else {
                assert_eq!(sqlite3_close(db), SQLITE_OK);
            }
        }
    }

    #[test]
    fn sqlite3_autovacuum_calls_guest_and_owns_each_destructor_once() {
        use std::sync::atomic::AtomicUsize;
        struct State {
            calls: AtomicUsize,
            drops: AtomicUsize,
        }
        unsafe extern "win64" fn vacuum(
            arg: *mut State,
            schema: *const c_char,
            pages: u32,
            free: u32,
            page_size: u32,
        ) -> u32 {
            if !schema.is_null()
                && CStr::from_ptr(schema) == c"main"
                && pages >= free
                && free > 0
                && page_size.is_power_of_two()
            {
                (*arg).calls.fetch_add(1, Ordering::Relaxed);
            }
            free
        }
        unsafe extern "win64" fn destroy(arg: *mut State) {
            (*arg).drops.fetch_add(1, Ordering::Relaxed);
        }
        unsafe {
            let mut db = std::ptr::null_mut();
            assert_eq!(sqlite3_open(c":memory:".as_ptr(), &mut db), SQLITE_OK);
            let state = State {
                calls: AtomicUsize::new(0),
                drops: AtomicUsize::new(0),
            };
            let arg = std::ptr::from_ref(&state).cast_mut().cast();
            let callback = vacuum as *const () as usize;
            let dtor = destroy as *const () as usize;
            crate::register_native_va(callback as u64, callback);
            crate::register_native_va(dtor as u64, dtor);
            let rc = sqlite3_autovacuum_pages(db, callback, arg, dtor);
            if sqlite3_libversion_number() >= 3_038_000 {
                assert_eq!(rc, SQLITE_OK);
                let sql=c"PRAGMA auto_vacuum=FULL; CREATE TABLE t(x); INSERT INTO t VALUES(zeroblob(131072)); DELETE FROM t;";
                assert_eq!(
                    sqlite3_exec(
                        db,
                        sql.as_ptr(),
                        0,
                        std::ptr::null_mut(),
                        std::ptr::null_mut()
                    ),
                    SQLITE_OK
                );
                assert!(state.calls.load(Ordering::Relaxed) > 0);
                assert_eq!(sqlite3_autovacuum_pages(db, callback, arg, dtor), SQLITE_OK);
                assert_eq!(state.drops.load(Ordering::Relaxed), 1);
                assert_eq!(
                    sqlite3_autovacuum_pages(db, 0, std::ptr::null_mut(), 0),
                    SQLITE_OK
                );
                assert_eq!(state.drops.load(Ordering::Relaxed), 2);
                assert_eq!(sqlite3_autovacuum_pages(db, callback, arg, dtor), SQLITE_OK);
                assert_eq!(sqlite3_close(db), SQLITE_OK);
                assert_eq!(state.drops.load(Ordering::Relaxed), 3);
            } else {
                assert!(matches!(rc, SQLITE_OK | SQLITE_ERROR));
                assert_eq!(sqlite3_close(db), SQLITE_OK);
            }
        }
    }

    #[test]
    fn sqlite3_drop_modules_honors_unaligned_keep_list() {
        unsafe {
            let mut db = std::ptr::null_mut();
            assert_eq!(sqlite3_open(c":memory:".as_ptr(), &mut db), SQLITE_OK);
            let mut raw = [0xa5u8; 18];
            let list = raw.as_mut_ptr().add(1).cast::<*const c_char>();
            list.write_unaligned(c"fts5".as_ptr());
            list.add(1).write_unaligned(std::ptr::null());
            let run = |sql: &CStr| {
                sqlite3_exec(
                    db,
                    sql.as_ptr(),
                    0,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                )
            };
            let available = run(c"CREATE VIRTUAL TABLE first USING fts5(x);") == SQLITE_OK;
            if available {
                assert_eq!(run(c"DROP TABLE first"), SQLITE_OK);
            }
            assert_eq!(sqlite3_drop_modules(db, list), SQLITE_OK);
            if available {
                assert_eq!(
                    run(c"CREATE VIRTUAL TABLE kept USING fts5(x); DROP TABLE kept;"),
                    SQLITE_OK
                );
            }
            assert_eq!(sqlite3_drop_modules(db, std::ptr::null()), SQLITE_OK);
            if available {
                assert_eq!(
                    run(c"CREATE VIRTUAL TABLE removed USING fts5(x);"),
                    SQLITE_ERROR
                );
            }
            assert_eq!(run(c"SELECT 42"), SQLITE_OK);
            assert_eq!(sqlite3_close(db), SQLITE_OK);
        }
    }

    #[test]
    fn sqlite3_connection_diagnostics() {
        let has_timeout = sql_sym!("sqlite3_setlk_timeout", unsafe extern "C" fn(*mut c_void, c_int, c_int) -> c_int).is_some();
        let has_message = sql_sym!("sqlite3_set_errmsg", unsafe extern "C" fn(*mut c_void, c_int, *const c_char) -> c_int).is_some();
        unsafe {
            let mut db = std::ptr::null_mut();
            assert_eq!(sqlite3_set_errmsg(db, SQLITE_ERROR, std::ptr::null()), SQLITE_MISUSE);
            assert_eq!(sqlite3_setlk_timeout(db, 0, 0), SQLITE_MISUSE);
            assert_eq!(sqlite3_open(c":memory:".as_ptr(), &mut db), SQLITE_OK);
            if has_timeout {
                assert_eq!(sqlite3_setlk_timeout(db, 0, 0), SQLITE_OK);
            }
            if has_message {
                assert_eq!(sqlite3_set_errmsg(db, SQLITE_CONSTRAINT, c"metadata conflict".as_ptr()), SQLITE_OK);
                assert_eq!(sqlite3_errcode(db), SQLITE_CONSTRAINT);
                assert_eq!(CStr::from_ptr(sqlite3_errmsg(db)), c"metadata conflict");
            }
            assert_eq!(sqlite3_close(db), SQLITE_OK);
        }
    }

    #[test]
    fn sqlite3_close_v2_retains_hooks_until_deferred_destruction() {
        use std::sync::atomic::AtomicUsize;

        unsafe extern "win64" fn progress_cb(arg: *mut c_void) -> c_int {
            let ctr = &*(arg as *const AtomicUsize);
            ctr.fetch_add(1, Ordering::Relaxed);
            0
        }

        unsafe {
            let cb_addr = progress_cb as *const () as usize;
            crate::register_native_va(cb_addr as u64, cb_addr);

            // 1. Deferred close_v2 with an active prepared statement keeps hooks alive through step(),
            //    then frees DbHooks once finalize() destroys the zombie connection.
            let mut db: *mut c_void = std::ptr::null_mut();
            let mem = CString::new(":memory:").unwrap();
            assert_eq!(sqlite3_open(mem.as_ptr(), &mut db), SQLITE_OK);
            assert!(!db.is_null());

            let hits = AtomicUsize::new(0);
            sqlite3_progress_handler(
                db,
                1,
                cb_addr,
                (&hits as *const AtomicUsize) as *mut c_void,
            );
            let db_key = db as usize;
            assert!(
                db_hooks_map().lock().unwrap().contains_key(&db_key),
                "hook entry must be tracked after sqlite3_progress_handler"
            );

            let sql = CString::new("SELECT 1;").unwrap();
            let mut stmt: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                sqlite3_prepare_v2(db, sql.as_ptr(), -1, &mut stmt, std::ptr::null_mut()),
                SQLITE_OK
            );
            assert!(!stmt.is_null());

            // close_v2 succeeds immediately while `stmt` is still unfinalized (deferred zombie).
            assert_eq!(sqlite3_close_v2(db), SQLITE_OK);
            assert!(
                db_hooks_map().lock().unwrap().contains_key(&db_key),
                "DbHooks must remain alive while unfinalized statements keep zombie db alive"
            );

            // Stepping the prepared statement after close_v2 still invokes progress_trampoline safely.
            assert_eq!(sqlite3_step(stmt), SQLITE_ROW);
            assert_eq!(sqlite3_column_int(stmt, 0), 1);
            assert!(
                hits.load(Ordering::Relaxed) > 0,
                "progress handler must safely fire after deferred sqlite3_close_v2"
            );

            // Finalizing the last statement triggers SQLite zombie teardown -> xDestroy frees DbHooks.
            assert_eq!(sqlite3_finalize(stmt), SQLITE_OK);
            assert!(
                !db_hooks_map().lock().unwrap().contains_key(&db_key),
                "DbHooks must be freed once zombie connection is actually destroyed"
            );

            // 2. Immediate close_v2 (no open statements) destroys connection and frees DbHooks immediately.
            let mut db2: *mut c_void = std::ptr::null_mut();
            assert_eq!(sqlite3_open(mem.as_ptr(), &mut db2), SQLITE_OK);
            sqlite3_progress_handler(
                db2,
                1,
                cb_addr,
                (&hits as *const AtomicUsize) as *mut c_void,
            );
            let db2_key = db2 as usize;
            assert!(db_hooks_map().lock().unwrap().contains_key(&db2_key));
            assert_eq!(sqlite3_close_v2(db2), SQLITE_OK);
            assert!(!db_hooks_map().lock().unwrap().contains_key(&db2_key));

            // 3. sqlite3_close returns SQLITE_BUSY while a statement is open without freeing hooks,
            //    then frees hooks when called again after finalize.
            let mut db3: *mut c_void = std::ptr::null_mut();
            assert_eq!(sqlite3_open(mem.as_ptr(), &mut db3), SQLITE_OK);
            sqlite3_progress_handler(
                db3,
                1,
                cb_addr,
                (&hits as *const AtomicUsize) as *mut c_void,
            );
            let db3_key = db3 as usize;
            let mut stmt3: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                sqlite3_prepare_v2(db3, sql.as_ptr(), -1, &mut stmt3, std::ptr::null_mut()),
                SQLITE_OK
            );
            assert_eq!(sqlite3_close(db3), SQLITE_BUSY);
            assert!(db_hooks_map().lock().unwrap().contains_key(&db3_key));
            assert_eq!(sqlite3_finalize(stmt3), SQLITE_OK);
            assert_eq!(sqlite3_close(db3), SQLITE_OK);
            assert!(!db_hooks_map().lock().unwrap().contains_key(&db3_key));
        }
    }

    #[test]
    fn sqlite3_in_memory_crud_and_float_bridge() {
        unsafe {
            assert!(sqlite3_libversion_number() >= 3_000_000);
            let ver = CStr::from_ptr(sqlite3_libversion()).to_str().unwrap();
            assert!(ver.starts_with("3."));

            let mut db: *mut c_void = std::ptr::null_mut();
            let mem = CString::new(":memory:").unwrap();
            assert_eq!(sqlite3_open(mem.as_ptr(), &mut db), SQLITE_OK);
            assert!(!db.is_null());

            let create_sql = CString::new(
                "CREATE TABLE items(id INTEGER PRIMARY KEY, name TEXT, score REAL, raw BLOB);",
            )
            .unwrap();
            let mut errmsg: *mut c_char = std::ptr::null_mut();
            assert_eq!(
                sqlite3_exec(db, create_sql.as_ptr(), 0, std::ptr::null_mut(), &mut errmsg),
                SQLITE_OK
            );
            assert!(errmsg.is_null());

            // Prepared insert with int64, text, double (via bridge), and blob
            let ins_sql =
                CString::new("INSERT INTO items(id, name, score, raw) VALUES(?1, ?2, ?3, ?4);")
                    .unwrap();
            let mut stmt: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                sqlite3_prepare_v2(db, ins_sql.as_ptr(), -1, &mut stmt, std::ptr::null_mut()),
                SQLITE_OK
            );
            assert_eq!(sqlite3_bind_parameter_count(stmt), 4);
            assert_eq!(sqlite3_bind_int64(stmt, 1, 42), SQLITE_OK);
            let name = CString::new("port-factory").unwrap();
            assert_eq!(
                sqlite3_bind_text(stmt, 2, name.as_ptr(), -1, SQLITE_TRANSIENT),
                SQLITE_OK
            );
            assert_eq!(sqlite3_bind_double_impl(stmt, 3, 98.75), SQLITE_OK);
            let blob = [1u8, 2, 3, 4, 5];
            assert_eq!(
                sqlite3_bind_blob(
                    stmt,
                    4,
                    blob.as_ptr() as *const c_void,
                    blob.len() as c_int,
                    SQLITE_TRANSIENT,
                ),
                SQLITE_OK
            );
            assert_eq!(sqlite3_step(stmt), SQLITE_DONE);
            assert_eq!(sqlite3_changes(db), 1);
            assert_eq!(sqlite3_last_insert_rowid(db), 42);
            assert_eq!(sqlite3_finalize(stmt), SQLITE_OK);

            // Query back and verify all column accessors
            let sel_sql = CString::new("SELECT id, name, score, raw FROM items;").unwrap();
            let mut qstmt: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                sqlite3_prepare_v2(db, sel_sql.as_ptr(), -1, &mut qstmt, std::ptr::null_mut()),
                SQLITE_OK
            );
            assert_eq!(sqlite3_column_count(qstmt), 4);
            assert_eq!(sqlite3_step(qstmt), SQLITE_ROW);
            assert_eq!(sqlite3_column_type(qstmt, 0), SQLITE_INTEGER);
            assert_eq!(sqlite3_column_int(qstmt, 0), 42);
            assert_eq!(sqlite3_column_int64(qstmt, 0), 42);
            assert_eq!(sqlite3_column_type(qstmt, 1), SQLITE_TEXT);
            let got_name = CStr::from_ptr(sqlite3_column_text(qstmt, 1) as *const c_char)
                .to_str()
                .unwrap();
            assert_eq!(got_name, "port-factory");
            assert_eq!(sqlite3_column_type(qstmt, 2), SQLITE_FLOAT);
            assert!((sqlite3_column_double_impl(qstmt, 2) - 98.75).abs() < 1e-12);
            assert_eq!(sqlite3_column_type(qstmt, 3), SQLITE_BLOB);
            assert_eq!(sqlite3_column_bytes(qstmt, 3), 5);
            let got_blob = std::slice::from_raw_parts(
                sqlite3_column_blob(qstmt, 3) as *const u8,
                5,
            );
            assert_eq!(got_blob, &blob);
            assert_eq!(sqlite3_step(qstmt), SQLITE_DONE);
            assert_eq!(sqlite3_finalize(qstmt), SQLITE_OK);

            // Syntax error sets errmsg cleanly
            let bad = CString::new("SELECT FROM WHERE;").unwrap();
            assert_ne!(
                sqlite3_exec(db, bad.as_ptr(), 0, std::ptr::null_mut(), &mut errmsg),
                SQLITE_OK
            );
            assert!(!errmsg.is_null());
            sqlite3_free(errmsg as *mut c_void);

            assert_eq!(sqlite3_close(db), SQLITE_OK);
        }
    }

    #[test]
    fn sqlite3_open16_and_win32_helpers_and_unaligned() {
        unsafe {
            // Unaligned UTF-16 ":memory:" for sqlite3_open16
            let mut raw = [0u8; 32];
            let odd_u16 = raw.as_mut_ptr().add(1) as *mut u16;
            crate::strings::write_wide_z(odd_u16, 12, ":memory:");
            let mut db_raw = [0u8; 16];
            let odd_pp_db = db_raw.as_mut_ptr().add(1) as *mut *mut c_void;
            assert_eq!(sqlite3_open16(odd_u16 as *const c_void, odd_pp_db), SQLITE_OK);
            let db = std::ptr::read_unaligned(odd_pp_db);
            assert!(!db.is_null());

            // Prepare16 + bind_text16
            let sql16 = to_wide_z("SELECT ?1;");
            let mut stmt: *mut c_void = std::ptr::null_mut();
            let mut tail: *const c_void = std::ptr::null();
            assert_eq!(
                sqlite3_prepare16_v2(
                    db,
                    sql16.as_ptr() as *const c_void,
                    -1,
                    &mut stmt,
                    &mut tail,
                ),
                SQLITE_OK
            );
            let val16 = to_wide_z("hello");
            assert_eq!(
                sqlite3_bind_text16(stmt, 1, val16.as_ptr() as *const c_void, -1, SQLITE_TRANSIENT),
                SQLITE_OK
            );
            assert_eq!(sqlite3_step(stmt), SQLITE_ROW);
            let got = CStr::from_ptr(sqlite3_column_text(stmt, 0) as *const c_char)
                .to_str()
                .unwrap();
            assert_eq!(got, "hello");
            assert_eq!(sqlite3_finalize(stmt), SQLITE_OK);
            assert_eq!(sqlite3_close_v2(db), SQLITE_OK);

            // Win32 string conversion & mprintf helpers
            assert_eq!(sqlite3_win32_is_nt(), 1);
            let u16_s = sqlite3_win32_utf8_to_unicode(b"abc\0".as_ptr() as *const c_char);
            assert!(!u16_s.is_null());
            let back = sqlite3_win32_unicode_to_utf8(u16_s);
            assert_eq!(CStr::from_ptr(back).to_str().unwrap(), "abc");
            sqlite3_free(u16_s as *mut c_void);
            sqlite3_free(back as *mut c_void);

            let fmt = CString::new("id=%d name=%Q").unwrap();
            let arg_s = CString::new("O'Brien").unwrap();
            let formatted = sqlite3_mprintf(fmt.as_ptr(), 7, arg_s.as_ptr() as u64, 0, 0, 0, 0);
            assert_eq!(CStr::from_ptr(formatted).to_str().unwrap(), "id=7 name='O''Brien'");
            sqlite3_free(formatted as *mut c_void);
        }
    }

    #[test]
    fn exports_present_in_winsqlite3_table() {
        for (symbol, target) in [
            ("sqlite3_create_module", sqlite3_create_module as *const ()),
            ("sqlite3_create_module_v2", sqlite3_create_module_v2 as *const ()),
            ("sqlite3_declare_vtab", sqlite3_declare_vtab as *const ()),
            ("sqlite3_rtree_geometry_callback", sqlite3_rtree_geometry_callback as *const ()),
            ("sqlite3_rtree_query_callback", sqlite3_rtree_query_callback as *const ()),
            ("sqlite3_vtab_collation", sqlite3_vtab_collation as *const ()),
            ("sqlite3_vtab_config", sqlite3_vtab_config as *const ()),
            ("sqlite3_vtab_distinct", sqlite3_vtab_distinct as *const ()),
            ("sqlite3_vtab_in", sqlite3_vtab_in as *const ()),
            ("sqlite3_vtab_in_first", sqlite3_vtab_in_first as *const ()),
            ("sqlite3_vtab_in_next", sqlite3_vtab_in_next as *const ()),
            ("sqlite3_vtab_nochange", sqlite3_vtab_nochange as *const ()),
            ("sqlite3_vtab_on_conflict", sqlite3_vtab_on_conflict as *const ()),
            ("sqlite3_vtab_rhs_value", sqlite3_vtab_rhs_value as *const ()),
        ] {
            assert_eq!(crate::lookup("winsqlite3.dll", symbol), Some(target), "{symbol}");
        }
        for sym in [
            "sqlite3_vmprintf",
            "sqlite3_vsnprintf",
            "sqlite3_autovacuum_pages",
            "sqlite3_drop_modules",
            "sqlite3_str_appendf",
            "sqlite3_str_vappendf",
            "sqlite3_create_filename",
            "sqlite3_free_filename",
            "sqlite3_filename_database",
            "sqlite3_filename_journal",
            "sqlite3_filename_wal",
            "sqlite3_set_errmsg",
            "sqlite3_setlk_timeout",
            "sqlite3_set_clientdata",
            "sqlite3_get_clientdata",
            "sqlite3_open",
            "sqlite3_open_v2",
            "sqlite3_open16",
            "sqlite3_close",
            "sqlite3_close_v2",
            "sqlite3_exec",
            "sqlite3_prepare_v2",
            "sqlite3_prepare_v3",
            "sqlite3_step",
            "sqlite3_finalize",
            "sqlite3_reset",
            "sqlite3_clear_bindings",
            "sqlite3_bind_int",
            "sqlite3_bind_int64",
            "sqlite3_bind_double",
            "sqlite3_bind_text",
            "sqlite3_bind_blob",
            "sqlite3_bind_null",
            "sqlite3_column_count",
            "sqlite3_column_name",
            "sqlite3_column_type",
            "sqlite3_column_int",
            "sqlite3_column_int64",
            "sqlite3_column_double",
            "sqlite3_column_text",
            "sqlite3_column_blob",
            "sqlite3_column_bytes",
            "sqlite3_errmsg",
            "sqlite3_errcode",
            "sqlite3_extended_errcode",
            "sqlite3_changes",
            "sqlite3_last_insert_rowid",
            "sqlite3_malloc",
            "sqlite3_free",
            "sqlite3_libversion",
            "sqlite3_libversion_number",
            "sqlite3_busy_timeout",
            "sqlite3_config",
            "sqlite3_result_double",
            "sqlite3_value_double",
            "sqlite3_version",
        ] {
            assert!(
                crate::lookup("winsqlite3.dll", sym).is_some(),
                "missing winsqlite3.dll!{sym}"
            );
        }
    }
}
