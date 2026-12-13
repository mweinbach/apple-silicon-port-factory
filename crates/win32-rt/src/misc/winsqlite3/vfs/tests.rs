use super::*;
use std::ptr::{addr_of_mut, null};

struct Registered(*mut c_void);
impl Drop for Registered {
    fn drop(&mut self) {
        unsafe {
            sqlite3_vfs_unregister(self.0);
        }
    }
}

#[test]
fn sqlite3_vfs_alias_does_not_modify_the_host_default() {
    unsafe {
        let original = sqlite3_vfs_find(null());
        let host = native_find(null());
        assert!(!original.is_null());
        assert_ne!(original, host.cast());
        assert_eq!(sqlite3_vfs_register(null_mut(), 1), SQLITE_MISUSE);
        assert_eq!(sqlite3_vfs_unregister(null_mut()), SQLITE_OK);
        let mut view = original.cast::<View>().read_unaligned();
        let name = c"Alias-Local";
        view.name = name.as_ptr() as usize;
        let mut data = [0x55u8; size_of::<View>() + 2];
        let alias = data.as_mut_ptr().add(1).cast::<View>();
        alias.write_unaligned(view);
        let _cleanup = Registered(alias.cast());
        assert_eq!(sqlite3_vfs_register(alias.cast(), 0), SQLITE_OK);
        assert_eq!(sqlite3_vfs_find(null()), original);
        assert_eq!(sqlite3_vfs_find(name.as_ptr()), alias.cast());
        assert!(sqlite3_vfs_find(c"alias-local".as_ptr()).is_null());
        assert_eq!(sqlite3_vfs_register(alias.cast(), 1), SQLITE_OK);
        assert_eq!(sqlite3_vfs_find(null()), alias.cast());
        assert_eq!(native_find(null()), host);
        assert!(native_find(name.as_ptr()).is_null());
        let mut db = null_mut();
        assert_eq!(sqlite3_open(c":memory:".as_ptr(), &mut db), SQLITE_OK);
        let mut storage = [0x55u8; 10];
        let output = storage.as_mut_ptr().add(1).cast::<*mut c_void>();
        assert_eq!(
            sqlite3_file_control(db, null(), 27, output.cast()),
            SQLITE_OK
        );
        assert_eq!(output.read_unaligned(), alias.cast());
        assert_eq!((storage[0], storage[9]), (0x55, 0x55));
        assert_eq!(sqlite3_close(db), SQLITE_OK);
        assert_eq!(sqlite3_vfs_unregister(alias.cast()), SQLITE_OK);
        assert_eq!(sqlite3_vfs_unregister(alias.cast()), SQLITE_OK);
        assert_eq!(sqlite3_vfs_find(null()), original);
        assert!(sqlite3_vfs_find(name.as_ptr()).is_null());
        assert_eq!((data[0], data[data.len() - 1]), (0x55, 0x55));
        view.version = 4;
        alias.write_unaligned(view);
        assert_eq!(sqlite3_vfs_register(alias.cast(), 0), SQLITE_MISUSE);
        assert_eq!(alias.read_unaligned().version, 4);
        assert!(sqlite3_database_file_object(name.as_ptr()).is_null());
    }
}

// A single-connection VFS with a real, memory-backed main file and rollback
// journal. No host file is created, read or deleted by this fixture.
#[derive(Default)]
struct Volume {
    files: [Vec<u8>; 2],
    main: usize,
    journal: usize,
    paired: usize,
    opens: usize,
    closes: usize,
    lock: i32,
    methods: [usize; 13],
}

#[repr(C)]
struct MemoryFile {
    methods: usize,
    volume: *mut Volume,
    index: usize,
}

unsafe fn data<'a>(file: *mut MemoryFile) -> &'a mut Vec<u8> {
    &mut (*(*file).volume).files[(*file).index]
}

unsafe extern "win64" fn mem_open(
    vfs: *mut View,
    name: *const c_char,
    file: *mut MemoryFile,
    flags: i32,
    out: *mut i32,
) -> i32 {
    let vol = &mut *(vfs.read_unaligned().app as *mut Volume);
    let index = if flags & 0x100 != 0 {
        vol.main = file as usize;
        0
    } else if flags & 0x800 != 0 {
        vol.journal = name as usize;
        if sqlite3_database_file_object(name) as usize == vol.main && vol.main != 0 {
            vol.paired += 1;
        }
        1
    } else {
        return SQLITE_CANTOPEN;
    };
    file.write_unaligned(MemoryFile {
        methods: vol.methods.as_ptr() as usize,
        volume: vol,
        index,
    });
    if !out.is_null() {
        out.write_unaligned(flags);
    }
    vol.opens += 1;
    SQLITE_OK
}

unsafe extern "win64" fn mem_access(
    v: *mut View,
    _: *const c_char,
    _: i32,
    exists: *mut i32,
) -> i32 {
    let vol = &*(v.read_unaligned().app as *const Volume);
    exists.write_unaligned(i32::from(!vol.files[1].is_empty()));
    SQLITE_OK
}

unsafe extern "win64" fn mem_delete(v: *mut View, _: *const c_char, _: i32) -> i32 {
    let vol = &mut *(v.read_unaligned().app as *mut Volume);
    vol.files[1].clear();
    SQLITE_OK
}

unsafe extern "win64" fn mem_path(
    _: *mut View,
    name: *const c_char,
    len: i32,
    out: *mut c_char,
) -> i32 {
    let bytes = CStr::from_ptr(name).to_bytes_with_nul();
    if bytes.len() > len as usize {
        return SQLITE_CANTOPEN;
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), out.cast(), bytes.len());
    SQLITE_OK
}

unsafe extern "win64" fn mem_close(file: *mut MemoryFile) -> i32 {
    (*(*file).volume).closes += 1;
    SQLITE_OK
}

unsafe extern "win64" fn mem_read(file: *mut MemoryFile, out: *mut u8, n: i32, pos: i64) -> i32 {
    let src = data(file).get(pos as usize..).unwrap_or_default();
    let copied = src.len().min(n as usize);
    std::ptr::copy_nonoverlapping(src.as_ptr(), out, copied);
    out.add(copied).write_bytes(0, n as usize - copied);
    if copied == n as usize {
        SQLITE_OK
    } else {
        SQLITE_IOERR | (2 << 8)
    }
}

unsafe extern "win64" fn mem_write(
    file: *mut MemoryFile,
    input: *const u8,
    n: i32,
    pos: i64,
) -> i32 {
    let dst = data(file);
    let end = pos as usize + n as usize;
    dst.resize(end.max(dst.len()), 0);
    dst[pos as usize..end].copy_from_slice(std::slice::from_raw_parts(input, n as usize));
    SQLITE_OK
}

unsafe extern "win64" fn mem_truncate(file: *mut MemoryFile, size: i64) -> i32 {
    data(file).resize(size as usize, 0);
    SQLITE_OK
}

unsafe extern "win64" fn mem_sync(_: *mut MemoryFile, _: i32) -> i32 {
    std::sync::atomic::fence(Ordering::SeqCst);
    SQLITE_OK
}

unsafe extern "win64" fn mem_size(file: *mut MemoryFile, out: *mut i64) -> i32 {
    out.write_unaligned(data(file).len() as i64);
    SQLITE_OK
}

unsafe extern "win64" fn mem_lock(file: *mut MemoryFile, mode: i32) -> i32 {
    (*(*file).volume).lock = mode;
    SQLITE_OK
}
unsafe extern "win64" fn mem_reserved(file: *mut MemoryFile, reserved: *mut i32) -> i32 {
    reserved.write_unaligned(i32::from((*(*file).volume).lock >= 2));
    SQLITE_OK
}
unsafe extern "win64" fn mem_control(_: *mut MemoryFile, _: i32, _: *mut c_void) -> i32 {
    SQLITE_NOTFOUND
}
unsafe extern "win64" fn mem_sector(_: *mut MemoryFile) -> i32 {
    512
}
unsafe extern "win64" fn mem_device(_: *mut MemoryFile) -> i32 {
    0
}

fn addr(f: *const ()) -> usize {
    crate::register_native_va(f as u64, f as usize);
    f as usize
}

fn memory_vfs(volume: &mut Volume) -> View {
    volume.methods = [
        1,
        addr(mem_close as *const ()),
        addr(mem_read as *const ()),
        addr(mem_write as *const ()),
        addr(mem_truncate as *const ()),
        addr(mem_sync as *const ()),
        addr(mem_size as *const ()),
        addr(mem_lock as *const ()),
        addr(mem_lock as *const ()),
        addr(mem_reserved as *const ()),
        addr(mem_control as *const ()),
        addr(mem_sector as *const ()),
        addr(mem_device as *const ()),
    ];
    let mut methods = utility_methods();
    methods[OPEN] = addr(mem_open as *const ());
    methods[DELETE] = addr(mem_delete as *const ());
    methods[ACCESS] = addr(mem_access as *const ());
    methods[FULL_PATH] = addr(mem_path as *const ());
    View {
        version: 2,
        file_size: size_of::<MemoryFile>() as i32,
        max_path: 256,
        name: c"memory-file-test".as_ptr() as usize,
        app: std::ptr::from_mut(volume) as usize,
        methods,
        ..View::default()
    }
}

#[test]
fn sqlite3_guest_vfs_pairs_real_journals_and_holds_through_deferred_close() {
    unsafe {
        let mut volume = Volume::default();
        let mut view = memory_vfs(&mut volume);
        let ptr = addr_of_mut!(view).cast::<c_void>();
        let _cleanup = Registered(ptr);
        let name = view.name as *const c_char;
        assert_eq!(sqlite3_vfs_register(ptr, 0), SQLITE_OK);
        assert_eq!(sqlite3_vfs_find(name), ptr);
        let mut db = null_mut();
        let flags = SQLITE_OPEN_CREATE | SQLITE_OPEN_READWRITE;
        assert_eq!(
            sqlite3_open_v2(c"local.db".as_ptr(), &mut db, flags, name),
            SQLITE_OK
        );
        assert_eq!(sqlite3_vfs_unregister(ptr), SQLITE_BUSY);
        let mut result = 0usize;
        assert_eq!(
            sqlite3_file_control(db, null(), 7, addr_of_mut!(result).cast()),
            SQLITE_OK
        );
        assert_eq!(result, volume.main);
        assert_eq!(
            sqlite3_file_control(db, null(), 27, addr_of_mut!(result).cast()),
            SQLITE_OK
        );
        assert_eq!(result, ptr as usize);
        let sql = c"PRAGMA journal_mode=DELETE; CREATE TABLE data(i); INSERT INTO data VALUES(11); BEGIN; UPDATE data SET i=5; ROLLBACK;";
        assert_eq!(
            sqlite3_exec(db, sql.as_ptr(), 0, null_mut(), null_mut()),
            SQLITE_OK
        );
        assert!(volume.paired > 0);
        assert!(volume.files[0].starts_with(b"SQLite format 3\0"));
        assert!(sqlite3_database_file_object(volume.journal as *const c_char).is_null());
        let mut stmt = null_mut();
        assert_eq!(
            sqlite3_prepare_v2(
                db,
                c"SELECT i FROM data".as_ptr(),
                -1,
                &mut stmt,
                null_mut()
            ),
            SQLITE_OK
        );
        assert_eq!(sqlite3_close_v2(db), SQLITE_OK);
        assert_eq!(sqlite3_vfs_unregister(ptr), SQLITE_BUSY);
        assert_eq!(sqlite3_step(stmt), SQLITE_ROW);
        assert_eq!(sqlite3_column_int(stmt, 0), 11);
        assert_eq!(sqlite3_finalize(stmt), SQLITE_OK);
        assert_eq!(volume.opens, volume.closes);
        assert_eq!(sqlite3_vfs_unregister(ptr), SQLITE_OK);
        assert!(sqlite3_vfs_find(name).is_null());
    }
}

#[test]
fn sqlite3_guest_vfs_rejects_bad_method_prefix_without_publishing_raw_callbacks() {
    unsafe {
        let mut volume = Volume::default();
        let mut view = memory_vfs(&mut volume);
        volume.methods[2] = 0;
        let ptr = addr_of_mut!(view).cast::<c_void>();
        let _cleanup = Registered(ptr);
        assert_eq!(sqlite3_vfs_register(ptr, 1), SQLITE_OK);
        let mut db = null_mut();
        let file = to_wide_z("invalid.db");
        assert_eq!(sqlite3_open16(file.as_ptr().cast(), &mut db), SQLITE_IOERR);
        assert_eq!(volume.opens, 1);
        assert_eq!(volume.closes, 1);
        assert_eq!(sqlite3_close(db), SQLITE_OK);
        assert_eq!(sqlite3_vfs_unregister(ptr), SQLITE_OK);
    }
}
