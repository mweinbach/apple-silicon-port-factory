//! Guest SQLite VFS registry. ABI and list order follow the public-domain
//! SQLite 3.54.1 definitions in Wine 12.0-rc2 include/winsqlite/winsqlite3.h
//! and libs/sqlite3/sqlite3.c (os.c, pager.c). Guest registrations never
//! become the application's or another framework's default host VFS.
//!
//! A guest VFS supplies its own storage and file callbacks. Only native
//! trampolines enter system SQLite, under a private name for the duration
//! of open. SQLite retains the VFS until the connection really closes,
//! including a close_v2 waiting for statements. No registry lock is held
//! while running callbacks. Named aliases of a built-in VFS use that
//! native provider without exposing native code pointers to the guest.

use super::*;
use crate::kernel32::memory::{inaccessible, read_terminated_bytes};
use std::cell::{RefCell, UnsafeCell};
use std::ptr::{null, null_mut};
use std::sync::atomic::AtomicUsize;

mod file;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct View {
    version: i32,
    file_size: i32,
    max_path: i32,
    _pad: i32,
    next: usize,
    name: usize,
    app: usize,
    methods: [usize; 16],
}

const _: () = assert!(size_of::<View>() == 168);
const OPEN: usize = 0;
const DELETE: usize = 1;
const ACCESS: usize = 2;
const FULL_PATH: usize = 3;
const RANDOM: usize = 8;
const SLEEP: usize = 9;
const TIME: usize = 10;
const LAST_ERROR: usize = 11;
const TIME64: usize = 12;
const PRIVATE_PREFIX: &[u8] = b"__winsqlite3_local_vfs_";

impl View {
    unsafe fn read(address: usize) -> Result<Self, c_int> {
        if address == 0 || inaccessible(address, 4, false).is_some() {
            return Err(SQLITE_MISUSE);
        }
        let version = (address as *const i32).read_unaligned();
        let len = match version {
            1 => 136,
            2 => 144,
            3 => 168,
            _ => return Err(SQLITE_MISUSE),
        };
        if inaccessible(address, len, false).is_some() {
            return Err(SQLITE_MISUSE);
        }
        let mut view = View::default();
        std::ptr::copy_nonoverlapping(
            address as *const u8,
            std::ptr::addr_of_mut!(view).cast(),
            len,
        );
        if !(8..=16 * 1024 * 1024).contains(&view.file_size)
            || !(1..=1024 * 1024).contains(&view.max_path)
            || view.name == 0
        {
            return Err(SQLITE_MISUSE);
        }
        Ok(view)
    }

    fn valid_callbacks(&self) -> bool {
        let mandatory = [OPEN, DELETE, ACCESS, FULL_PATH, RANDOM, SLEEP, TIME];
        mandatory.iter().all(|&i| self.methods[i] != 0)
            && self.methods.iter().all(|&p| p == 0 || callable(p))
    }
}

fn name_at(p: usize) -> Result<CString, c_int> {
    let bytes = read_terminated_bytes::<1>(p, 65536).map_err(|_| SQLITE_MISUSE)?;
    if bytes.is_empty() || bytes.starts_with(PRIVATE_PREFIX) {
        return Err(SQLITE_MISUSE);
    }
    CString::new(bytes).map_err(|_| SQLITE_MISUSE)
}

struct Entry {
    guest: usize,
    name: CString,
    view: View,
    // Native aliases have the same target and a distinct guest identity.
    native: Option<CString>,
}

struct Builtin {
    original: usize,
    // Keep the public projection alive even when temporarily unregistered.
    _view: Box<View>,
    entry: Arc<Entry>,
}

#[derive(Default)]
struct Registry {
    entries: Vec<Arc<Entry>>,
    builtins: Vec<Builtin>,
}

fn registry() -> &'static Mutex<Registry> {
    static VFS: OnceLock<Mutex<Registry>> = OnceLock::new();
    VFS.get_or_init(Mutex::default)
}

unsafe fn native_find(name: *const c_char) -> *mut View {
    let Some(find) = sql_sym!(
        "sqlite3_vfs_find",
        unsafe extern "C" fn(*const c_char) -> *mut View
    ) else {
        return null_mut();
    };
    find(name)
}

// Never return Darwin function addresses through sqlite3_vfs_find. The
// built-in projection supports copying, promotion and the time, randomness
// and sleep callbacks. Direct guest access to native file handles and
// dynamic library hooks is deliberately unavailable.
fn utility_methods() -> [usize; 16] {
    let mut methods = [0; 16];
    methods[RANDOM] = random_bytes as *const () as usize;
    methods[SLEEP] = sleep_us as *const () as usize;
    methods[TIME] = current_time as *const () as usize;
    methods[TIME64] = current_time64 as *const () as usize;
    for &p in &methods {
        if p != 0 {
            crate::register_native_va(p as u64, p);
        }
    }
    methods
}

unsafe extern "win64" fn random_bytes(_: usize, bytes: i32, out: *mut u8) -> i32 {
    if bytes <= 0 || out.is_null() || inaccessible(out as usize, bytes as usize, true).is_some() {
        return 0;
    }
    let Some(random) = sql_sym!("sqlite3_randomness", unsafe extern "C" fn(i32, *mut u8)) else {
        return 0;
    };
    random(bytes, out);
    bytes
}

unsafe extern "win64" fn sleep_us(_: usize, micros: i32) -> i32 {
    if micros <= 0 {
        return 0;
    }
    std::thread::sleep(std::time::Duration::from_micros(micros as u64));
    micros
}

fn julian_ms() -> i64 {
    const EPOCH_JULIAN_MS: i64 = 210_866_760_000_000;
    let delta = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    EPOCH_JULIAN_MS
        + match delta {
            Ok(d) => d.as_millis() as i64,
            Err(d) => -(d.duration().as_millis() as i64),
        }
}

unsafe extern "win64" fn current_time(_: usize, out: *mut f64) -> i32 {
    if out.is_null() || inaccessible(out as usize, 8, true).is_some() {
        return SQLITE_MISUSE;
    }
    out.write_unaligned(julian_ms() as f64 / 86_400_000.);
    SQLITE_OK
}

unsafe extern "win64" fn current_time64(_: usize, out: *mut i64) -> i32 {
    if out.is_null() || inaccessible(out as usize, 8, true).is_some() {
        return SQLITE_MISUSE;
    }
    out.write_unaligned(julian_ms());
    SQLITE_OK
}

impl Registry {
    unsafe fn project(&mut self, raw: *mut View) -> Option<Arc<Entry>> {
        if raw.is_null() {
            return None;
        }
        if let Some(known) = self.builtins.iter().find(|x| x.original == raw as usize) {
            return Some(known.entry.clone());
        }
        let source = View::read(raw as usize).ok()?;
        let name = name_at(source.name).ok()?;
        let mut copy = Box::new(View {
            version: 2,
            file_size: source.file_size,
            max_path: source.max_path,
            name: name.as_ptr() as usize,
            methods: utility_methods(),
            ..View::default()
        });
        let guest = std::ptr::from_mut(&mut *copy) as usize;
        copy.app = guest;
        let entry = Arc::new(Entry {
            guest,
            native: Some(name.clone()),
            name,
            view: *copy,
        });
        self.builtins.push(Builtin {
            original: raw as usize,
            _view: copy,
            entry: entry.clone(),
        });
        self.entries.push(entry.clone());
        Some(entry)
    }

    fn by_name(&self, name: Option<&CStr>) -> Option<Arc<Entry>> {
        self.entries
            .iter()
            .find(|x| name.is_none_or(|n| n == x.name.as_c_str()))
            .cloned()
    }

    unsafe fn resolve(&mut self, name: Option<&CStr>) -> Option<Arc<Entry>> {
        if self.builtins.is_empty() {
            self.project(native_find(null()))?;
        }
        if let Some(found) = self.by_name(name) {
            return Some(found);
        }
        if let Some(name) = name {
            self.project(native_find(name.as_ptr()))?;
            return self.by_name(Some(name));
        }
        None
    }

    fn remove(&mut self, guest: usize) -> Option<Arc<Entry>> {
        let index = self.entries.iter().position(|e| e.guest == guest)?;
        Some(self.entries.remove(index))
    }

    unsafe fn relink(&self) {
        // Guests must leave registered objects alive. Revalidate the sole
        // mutable field and copy without assuming alignment.
        for (i, entry) in self.entries.iter().enumerate() {
            let slot = entry.guest.wrapping_add(std::mem::offset_of!(View, next));
            if inaccessible(slot, size_of::<usize>(), true).is_none() {
                let next = self.entries.get(i + 1).map_or(0, |e| e.guest);
                (slot as *mut usize).write_unaligned(next);
            }
        }
    }
}

pub(super) unsafe fn find(name: *const c_char) -> *mut c_void {
    let query = if name.is_null() {
        None
    } else {
        let Ok(name) = name_at(name as usize) else {
            return null_mut();
        };
        Some(name)
    };
    let mut state = registry().lock().unwrap_or_else(|e| e.into_inner());
    state
        .resolve(query.as_deref())
        .map_or(null_mut(), |entry| entry.guest as *mut c_void)
}

pub(super) unsafe fn register(guest: *mut c_void, make_default: i32) -> i32 {
    let address = guest as usize;
    let Ok(view) = View::read(address) else {
        return SQLITE_MISUSE;
    };
    let Ok(name) = name_at(view.name) else {
        return SQLITE_MISUSE;
    };
    if inaccessible(address + std::mem::offset_of!(View, next), 8, true).is_some() {
        return SQLITE_MISUSE;
    }
    let mut state = registry().lock().unwrap_or_else(|e| e.into_inner());
    if state.builtins.is_empty() && state.resolve(None).is_none() {
        return SQLITE_ERROR;
    }
    if state
        .entries
        .iter()
        .any(|e| e.name == name && e.guest != address)
    {
        return SQLITE_MISUSE;
    }
    let entry = if let Some(existing) = state.remove(address) {
        existing
    } else if let Some(builtin) = state.builtins.iter().find(|p| p.entry.guest == address) {
        builtin.entry.clone()
    } else {
        let native = state
            .builtins
            .iter()
            .find(|p| {
                let base = p.entry.view;
                view.app == base.app
                    && view.methods == base.methods
                    && view.version == base.version
                    && view.file_size == base.file_size
                    && view.max_path == base.max_path
            })
            .and_then(|p| p.entry.native.clone());
        if native.is_none() && !view.valid_callbacks() {
            return SQLITE_MISUSE;
        }
        Arc::new(Entry {
            guest: address,
            name,
            view,
            native,
        })
    };
    let index = usize::from(make_default == 0 && !state.entries.is_empty());
    state.entries.insert(index, entry);
    state.relink();
    SQLITE_OK
}

pub(super) unsafe fn unregister(guest: *mut c_void) -> i32 {
    let mut state = registry().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(active) = state.entries.iter().find(|e| e.guest == guest as usize) {
        if active.native.is_none() && Arc::strong_count(active) > 1 {
            // Do not let a caller free a live callback table.
            return SQLITE_BUSY;
        }
    }
    state.remove(guest as usize);
    state.relink();
    SQLITE_OK
}

thread_local! {
    static ACTIVE: RefCell<Vec<usize>> = const { RefCell::new(Vec::new()) };
}

pub(super) fn in_callback(db: *mut c_void) -> bool {
    ACTIVE.with_borrow(|stack| stack.contains(&(db as usize)))
}

pub(super) struct Bridge {
    header: UnsafeCell<View>,
    entry: Arc<Entry>,
    name: CString,
    db: AtomicUsize,
}

// SQLite can modify header.next under its static mutex while linking
// this native VFS. After publication we access only immutable fields and
// the atomic database identity. The guest's table is a separate object.
unsafe impl Sync for Bridge {}

impl Bridge {
    fn new(entry: Arc<Entry>) -> Arc<Self> {
        let name = to_cstring_lossy(&format!(
            "__winsqlite3_local_vfs_{:032x}",
            u128::from_le_bytes(crate::misc::new_guid())
        ));
        let mut header = View {
            version: 2,
            file_size: entry.view.file_size + size_of::<file::File>() as i32,
            max_path: entry.view.max_path,
            name: name.as_ptr() as usize,
            ..View::default()
        };
        header.methods[OPEN] = file::open as *const () as usize;
        header.methods[DELETE] = delete as *const () as usize;
        header.methods[ACCESS] = access as *const () as usize;
        header.methods[FULL_PATH] = full_path as *const () as usize;
        header.methods[RANDOM] = random as *const () as usize;
        header.methods[SLEEP] = sleep as *const () as usize;
        header.methods[TIME] = time as *const () as usize;
        if entry.view.methods[TIME64] != 0 {
            header.methods[TIME64] = time64 as *const () as usize;
        }
        if entry.view.methods[LAST_ERROR] != 0 {
            header.methods[LAST_ERROR] = last_error as *const () as usize;
        }
        let result = Arc::new(Self {
            header: UnsafeCell::new(header),
            entry,
            name,
            db: AtomicUsize::new(0),
        });
        unsafe { (*result.header.get()).app = Arc::as_ptr(&result) as usize };
        result
    }

    unsafe fn from_vfs<'a>(vfs: *mut View) -> &'a Self {
        &*((*vfs).app as *const Self)
    }

    unsafe fn invoke(&self, method: usize, this: usize, args: [u64; 4]) -> i32 {
        if !callable(method) || inaccessible(this, 8, false).is_some() {
            return SQLITE_IOERR;
        }
        let db = self.db.load(Ordering::Acquire);
        ACTIVE.with_borrow_mut(|s| s.push(db));
        let rc = crate::call_guest8(
            method,
            this as u64,
            args[0],
            args[1],
            args[2],
            args[3],
            0,
            0,
            0,
        );
        ACTIVE.with_borrow_mut(|s| s.pop());
        rc as i32
    }

    unsafe fn call(&self, index: usize, args: [u64; 4]) -> i32 {
        self.invoke(self.entry.view.methods[index], self.entry.guest, args)
    }
}

unsafe extern "C" fn delete(vfs: *mut View, name: *const c_char, sync: i32) -> i32 {
    Bridge::from_vfs(vfs).call(DELETE, [name as u64, sync as u64, 0, 0])
}
unsafe extern "C" fn access(
    vfs: *mut View,
    name: *const c_char,
    flags: i32,
    result: *mut i32,
) -> i32 {
    Bridge::from_vfs(vfs).call(ACCESS, [name as u64, flags as u64, result as u64, 0])
}
unsafe extern "C" fn full_path(
    vfs: *mut View,
    name: *const c_char,
    bytes: i32,
    out: *mut c_char,
) -> i32 {
    if bytes <= 0 || out.is_null() {
        return SQLITE_CANTOPEN;
    }
    out.write(0);
    let rc = Bridge::from_vfs(vfs).call(FULL_PATH, [name as u64, bytes as u64, out as u64, 0]);
    if rc == SQLITE_OK && (out.read() == 0 || libc::memchr(out.cast(), 0, bytes as usize).is_null())
    {
        return SQLITE_CANTOPEN;
    }
    rc
}
unsafe extern "C" fn random(vfs: *mut View, n: i32, out: *mut c_char) -> i32 {
    Bridge::from_vfs(vfs)
        .call(RANDOM, [n as u64, out as u64, 0, 0])
        .clamp(0, n.max(0))
}
unsafe extern "C" fn sleep(vfs: *mut View, us: i32) -> i32 {
    Bridge::from_vfs(vfs).call(SLEEP, [us as u64, 0, 0, 0])
}
unsafe extern "C" fn time(vfs: *mut View, out: *mut f64) -> i32 {
    Bridge::from_vfs(vfs).call(TIME, [out as u64, 0, 0, 0])
}
unsafe extern "C" fn time64(vfs: *mut View, out: *mut i64) -> i32 {
    Bridge::from_vfs(vfs).call(TIME64, [out as u64, 0, 0, 0])
}
unsafe extern "C" fn last_error(vfs: *mut View, n: i32, out: *mut c_char) -> i32 {
    Bridge::from_vfs(vfs).call(LAST_ERROR, [n as u64, out as u64, 0, 0])
}

// Return None for normal native opens. In particular, unknown VFS names
// still reach SQLite and yield its ordinary, closable error handle.
pub(super) unsafe fn try_open(
    raw: &str,
    flags: c_int,
    requested: *const c_char,
    wide: bool,
    out: *mut *mut c_void,
) -> Option<i32> {
    let query = if requested.is_null() {
        None
    } else {
        let Ok(name) = name_at(requested as usize) else {
            return Some(SQLITE_MISUSE);
        };
        Some(name)
    };
    let entry = {
        let state = registry().lock().unwrap_or_else(|e| e.into_inner());
        let original = state.builtins.first()?;
        if let Some(entry) = state.by_name(query.as_deref()) {
            if original.entry.guest == entry.guest
                || (query.is_some() && state.builtins.iter().any(|p| p.entry.guest == entry.guest))
            {
                return None;
            }
            entry
        } else if query.is_none()
            || state
                .builtins
                .iter()
                .any(|p| Some(p.entry.name.as_c_str()) == query.as_deref())
        {
            return Some(SQLITE_CANTOPEN);
        } else {
            return None;
        }
    };
    if raw.starts_with("file:") && raw.contains('?') {
        // A URI can override the VFS argument, including via encoded keys.
        // Do not silently open a host file under a different provider.
        return Some(SQLITE_CANTOPEN);
    }
    let Some(open) = sql_sym!(
        "sqlite3_open_v2",
        unsafe extern "C" fn(*const c_char, *mut *mut c_void, i32, *const c_char) -> i32
    ) else {
        return Some(SQLITE_ERROR);
    };
    let bridge = Bridge::new(entry);
    let mut db = null_mut();
    let mut rc = if let Some(native) = &bridge.entry.native {
        let path = to_cstring_lossy(&translate_sqlite_path(raw));
        open(path.as_ptr(), &mut db, flags, native.as_ptr())
    } else {
        let Some(register) = sql_sym!(
            "sqlite3_vfs_register",
            unsafe extern "C" fn(*mut View, i32) -> i32
        ) else {
            return Some(SQLITE_NOTFOUND);
        };
        let Some(unregister) = sql_sym!(
            "sqlite3_vfs_unregister",
            unsafe extern "C" fn(*mut View) -> i32
        ) else {
            return Some(SQLITE_NOTFOUND);
        };
        let path = to_cstring_lossy(raw);
        let rc = register(bridge.header.get(), 0);
        if rc != SQLITE_OK {
            return Some(rc);
        }
        let rc = open(path.as_ptr(), &mut db, flags, bridge.name.as_ptr());
        if unregister(bridge.header.get()) != SQLITE_OK {
            // SQLite may still own the native registration. Keep storage
            // alive and do not report a successful guest open.
            log::error!("winsqlite3: failed to detach a private VFS registration");
            std::mem::forget(Arc::clone(&bridge));
            SQLITE_ERROR
        } else {
            rc
        }
    };
    bridge.db.store(db as usize, Ordering::Release);
    if rc == SQLITE_OK && !db.is_null() {
        if wide {
            // sqlite3_open16 selects native UTF-16 for new databases.
            let exec = sql_sym!(
                "sqlite3_exec",
                unsafe extern "C" fn(
                    *mut c_void,
                    *const c_char,
                    *const c_void,
                    *mut c_void,
                    *mut *mut c_char,
                ) -> i32
            );
            rc = match exec {
                Some(exec) => exec(
                    db,
                    c"PRAGMA encoding='UTF-16le'".as_ptr(),
                    null(),
                    null_mut(),
                    null_mut(),
                ),
                None => SQLITE_NOTFOUND,
            };
        }
        if rc == SQLITE_OK && bridge.entry.native.is_none() {
            // The same per-connection destructor that retains callback
            // contexts also retains this VFS through deferred close_v2.
            let key = db as usize;
            db_hooks_map()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .entry(key)
                .or_default()
                .vfs = Some(bridge.clone());
            ensure_db_hooks_gc(db);
            let mut hooks = db_hooks_map().lock().unwrap_or_else(|e| e.into_inner());
            if !hooks.get(&key).is_some_and(|h| h.gc_registered) {
                hooks.remove(&key);
                rc = SQLITE_ERROR;
            }
        }
    }
    Some(extensions::finish_open(db, rc, flags, out, Some(bridge)))
}

pub(super) unsafe fn project_pointer(
    db: *mut c_void,
    op: i32,
    native: *mut c_void,
) -> Result<*mut c_void, i32> {
    const VFS_POINTER: i32 = 27;
    if native.is_null() {
        return Ok(null_mut());
    }
    if let Some(bridge) = connections().vfs(db) {
        if op == VFS_POINTER {
            if native == bridge.header.get().cast() || bridge.entry.native.is_some() {
                return Ok(bridge.entry.guest as *mut c_void);
            }
        } else if bridge.entry.native.is_none() {
            return file::project(native).ok_or(SQLITE_NOTFOUND);
        }
    }
    if op == VFS_POINTER {
        return registry()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .project(native.cast())
            .map(|entry| entry.guest as *mut c_void)
            .ok_or(SQLITE_NOTFOUND);
    }
    Ok(native)
}

pub(super) fn database_file_object(name: *const c_char) -> *mut c_void {
    file::database_file_object(name)
}

#[cfg(test)]
mod tests;
