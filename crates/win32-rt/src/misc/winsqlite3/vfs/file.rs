//! Translate SQLite's v1 I/O operations. The real sqlite3_file remains
//! native. Its extra szOsFile bytes hold a distinct guest file object,
//! so a guest method pointer can never become a native SQLite call target.

use super::*;

const MAIN_DB: i32 = 0x100;
const MAIN_JOURNAL: i32 = 0x800;
const WAL: i32 = 0x80000;

#[repr(C)]
struct Methods {
    version: i32,
    close: unsafe extern "C" fn(*mut File) -> i32,
    read: unsafe extern "C" fn(*mut File, *mut c_void, i32, i64) -> i32,
    write: unsafe extern "C" fn(*mut File, *const c_void, i32, i64) -> i32,
    truncate: unsafe extern "C" fn(*mut File, i64) -> i32,
    sync: unsafe extern "C" fn(*mut File, i32) -> i32,
    size: unsafe extern "C" fn(*mut File, *mut i64) -> i32,
    lock: unsafe extern "C" fn(*mut File, i32) -> i32,
    unlock: unsafe extern "C" fn(*mut File, i32) -> i32,
    reserved: unsafe extern "C" fn(*mut File, *mut i32) -> i32,
    control: unsafe extern "C" fn(*mut File, i32, *mut c_void) -> i32,
    sector: unsafe extern "C" fn(*mut File) -> i32,
    device: unsafe extern "C" fn(*mut File) -> i32,
    // Later-version optional operations, including shared memory and mmap.
    extension: [usize; 6],
}

static METHODS: Methods = Methods {
    version: 1,
    close,
    read,
    write,
    truncate,
    sync,
    size,
    lock,
    unlock,
    reserved,
    control,
    sector,
    device,
    extension: [0; 6],
};

#[repr(C)]
pub(super) struct File {
    methods: *const Methods,
    bridge: *const Bridge,
    callbacks: [usize; 12],
    // Journal and WAL filename identities, never compared by path text.
    related: [usize; 2],
    journal_name: usize,
}

const _: () = {
    assert!(size_of::<Methods>() == 152);
    assert!(size_of::<File>() == 136);
};

struct Journal {
    main: usize,
    open: usize,
}

fn journals() -> &'static Mutex<HashMap<usize, Journal>> {
    static JOURNALS: OnceLock<Mutex<HashMap<usize, Journal>>> = OnceLock::new();
    JOURNALS.get_or_init(Mutex::default)
}

pub(super) fn database_file_object(name: *const c_char) -> *mut c_void {
    // Never pass an untrusted string to the native API. It walks backwards
    // through pager-private memory preceding the filename.
    journals()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(name as usize))
        .filter(|j| j.open != 0)
        .map_or(null_mut(), |j| j.main as *mut c_void)
}

unsafe fn bind(file: *mut File, name: *const c_char, flags: i32) {
    if name.is_null() {
        return;
    }
    let guest = file.add(1) as usize;
    if flags & MAIN_DB != 0 {
        // SQLite guarantees a pager filename here, before the guest has
        // seen its pointer. The two names are embedded in that allocation.
        let related = [
            sqlite3_filename_journal(name) as usize,
            sqlite3_filename_wal(name) as usize,
        ];
        (*file).related = related;
        let mut table = journals().lock().unwrap_or_else(|e| e.into_inner());
        for key in related.into_iter().filter(|&p| p != 0) {
            table.insert(
                key,
                Journal {
                    main: guest,
                    open: 0,
                },
            );
        }
    } else if flags & (MAIN_JOURNAL | WAL) != 0 {
        let mut table = journals().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(record) = table.get_mut(&(name as usize)) {
            (*file).journal_name = name as usize;
            record.open = guest;
        }
    }
}

unsafe fn unbind(file: *mut File) {
    let mut table = journals().lock().unwrap_or_else(|e| e.into_inner());
    for key in (*file).related.into_iter().filter(|&p| p != 0) {
        table.remove(&key);
    }
    if let Some(record) = table.get_mut(&(*file).journal_name) {
        if record.open == file.add(1) as usize {
            record.open = 0;
        }
    }
}

pub(super) unsafe fn project(file: *mut c_void) -> Option<*mut c_void> {
    if file.is_null() {
        return Some(null_mut());
    }
    let raw = file.cast::<File>();
    std::ptr::eq((*raw).methods, &METHODS).then(|| raw.add(1).cast())
}

pub(super) unsafe extern "C" fn open(
    vfs: *mut View,
    name: *const c_char,
    file: *mut File,
    flags: i32,
    out: *mut i32,
) -> i32 {
    let bridge = Bridge::from_vfs(vfs);
    file.write(File {
        methods: null(),
        bridge,
        callbacks: [0; 12],
        related: [0; 2],
        journal_name: 0,
    });
    let guest = file.add(1).cast::<usize>();
    guest.write_unaligned(0);
    bind(file, name, flags);
    let rc = bridge.call(OPEN, [name as u64, guest as u64, flags as u64, out as u64]);
    let methods = guest.read_unaligned();
    if methods == 0 || inaccessible(methods, 104, false).is_some() {
        unbind(file);
        return if rc == SQLITE_OK { SQLITE_IOERR } else { rc };
    }
    let version = (methods as *const i32).read_unaligned();
    let callbacks = ((methods + 8) as *const [usize; 12]).read_unaligned();
    if !(1..=3).contains(&version) || !callbacks.iter().all(|&p| callable(p)) {
        // xOpen may have partially opened a file. Honor its close method
        // even when the rest of the dispatch table is not usable.
        if callable(callbacks[0]) {
            bridge.invoke(callbacks[0], guest as usize, [0; 4]);
        }
        unbind(file);
        return if rc == SQLITE_OK { SQLITE_IOERR } else { rc };
    }
    (*file).callbacks = callbacks;
    (*file).methods = &METHODS;
    // SQLite calls xClose after a failed xOpen with non-NULL pMethods.
    rc
}

unsafe fn call(file: *mut File, index: usize, a: u64, b: u64, c: u64) -> i32 {
    let bridge = &*(*file).bridge;
    bridge.invoke((*file).callbacks[index], file.add(1) as usize, [a, b, c, 0])
}

unsafe extern "C" fn close(file: *mut File) -> i32 {
    let rc = call(file, 0, 0, 0, 0);
    unbind(file);
    (*file).methods = null();
    rc
}
unsafe extern "C" fn read(file: *mut File, out: *mut c_void, size: i32, pos: i64) -> i32 {
    call(file, 1, out as u64, size as u64, pos as u64)
}
unsafe extern "C" fn write(file: *mut File, data: *const c_void, size: i32, pos: i64) -> i32 {
    call(file, 2, data as u64, size as u64, pos as u64)
}
unsafe extern "C" fn truncate(file: *mut File, size: i64) -> i32 {
    call(file, 3, size as u64, 0, 0)
}
unsafe extern "C" fn sync(file: *mut File, flags: i32) -> i32 {
    call(file, 4, flags as u64, 0, 0)
}
unsafe extern "C" fn size(file: *mut File, result: *mut i64) -> i32 {
    call(file, 5, result as u64, 0, 0)
}
unsafe extern "C" fn lock(file: *mut File, flags: i32) -> i32 {
    call(file, 6, flags as u64, 0, 0)
}
unsafe extern "C" fn unlock(file: *mut File, flags: i32) -> i32 {
    call(file, 7, flags as u64, 0, 0)
}
unsafe extern "C" fn reserved(file: *mut File, result: *mut i32) -> i32 {
    call(file, 8, result as u64, 0, 0)
}
unsafe extern "C" fn control(file: *mut File, op: i32, arg: *mut c_void) -> i32 {
    // Only scalar, non-owning requests. Never expose native callback
    // addresses or accept a guest buffer for a later SQLite free.
    match op {
        1 | 4..=6 | 8..=11 | 13 | 18..=22 | 24 | 31..=34 | 36..=37 | 39..=40 | 43..=44 => {
            call(file, 9, op as u64, arg as u64, 0)
        }
        _ => SQLITE_NOTFOUND,
    }
}
unsafe extern "C" fn sector(file: *mut File) -> i32 {
    call(file, 10, 0, 0, 0)
}
unsafe extern "C" fn device(file: *mut File) -> i32 {
    call(file, 11, 0, 0, 0)
}
