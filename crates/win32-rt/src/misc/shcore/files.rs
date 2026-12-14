//! File-backed Shell IStream, adapted from Wine 12.0-rc2 dlls/shcore/main.c
//! (SHCreateStreamOnFile*, filestream_* and shstream_*), dlls/shcore/shcore.spec.
//! Copyright 2002 Jon Griffiths, 2016 Sebastian Lackner. LGPL-2.1-or-later.
//! See also dlls/shcore/tests/shcore.c and dlls/shlwapi/tests/istream.c.

use crate::com::{self, ComObj, Guid, IID_ISequentialStream, IID_IStream};
use crate::kernel32::{file, string::mb_to_wide, threads::CloseHandle};
use crate::misc::{coml2::STATSTG, ole32::CoTaskMemAlloc};
use crate::types::{
    err, BOOL, E_FAIL, E_INVALIDARG, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, FALSE, FILETIME, HANDLE,
    HRESULT, INVALID_HANDLE_VALUE, S_FALSE, S_OK,
};
use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::{Mutex, OnceLock};

const STGM_READ: u32 = 0;
const STGM_WRITE: u32 = 1;
const STGM_READWRITE: u32 = 2;
const STGM_SHARE_EXCLUSIVE: u32 = 0x10;
const STGM_SHARE_DENY_WRITE: u32 = 0x20;
const STGM_SHARE_DENY_READ: u32 = 0x30;
const STGM_SHARE_DENY_NONE: u32 = 0x40;
const STGM_CREATE: u32 = 0x1000;
const STGM_TRANSACTED: u32 = 0x0001_0000;
const STGM_CONVERT: u32 = 0x0002_0000;
const STGM_DELETEONRELEASE: u32 = 0x0400_0000;
const STATFLAG_NONAME: u32 = 1;
const STG_E_ACCESSDENIED: HRESULT = 0x8003_0005u32 as i32;
const STG_E_INVALIDPOINTER: HRESULT = 0x8003_0009u32 as i32;
const GENERIC_READ: u32 = 0x8000_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;
const FILE_SHARE_READ: u32 = 1;
const FILE_SHARE_WRITE: u32 = 2;
const FILE_FLAG_DELETE_ON_CLOSE: u32 = 0x0400_0000;
// The NT UNICODE_STRING byte length, including room for a terminator, is a USHORT.
const MAX_PATH_UNITS: usize = u16::MAX as usize / 2;
const CREATE_NEW: u32 = 1;
const CREATE_ALWAYS: u32 = 2;
const OPEN_EXISTING: u32 = 3;
const OPEN_ALWAYS: u32 = 4;
const FILE_BEGIN: u32 = 0;
const FILE_CURRENT: u32 = 1;

fn win32_error(code: u32) -> HRESULT {
    match code as i32 {
        0 => E_FAIL,
        hr if hr < 0 => hr,
        _ => (0x8007_0000 | (code & 0xffff)) as HRESULT,
    }
}

// CreateFileW holds a share lease on the opened descriptor across both
// Shell and direct Win32 opens. Do not key an additional lease by path,
// since a directory entry may be replaced while a stream is alive.
unsafe fn prepare_stream(handle: HANDLE, truncate: bool) -> Result<(), u32> {
    let opened = file::get_file(handle).ok_or(err::ERROR_INVALID_HANDLE)?;
    match opened.kind {
        file::FileKind::Disk => {}
        // NUL deliberately discards data. Other synthetic device handles
        // are for DeviceIoControl and cannot stand in for a disk stream.
        file::FileKind::Null => return Ok(()),
        file::FileKind::Dir => return Err(err::ERROR_ACCESS_DENIED),
        _ => return Err(err::ERROR_INVALID_FUNCTION),
    }
    let meta = opened.file().metadata().map_err(|e| {
        e.raw_os_error()
            .map(crate::types::errno_to_win32)
            .unwrap_or(err::ERROR_INVALID_FUNCTION)
    })?;
    // OPEN_ALWAYS starts at offset zero. Match CREATE_ALWAYS only once
    // the descriptor is known to be compatible with every live stream.
    if truncate && meta.is_file() && file::SetEndOfFile(handle) == FALSE {
        return Err(crate::teb::last_error());
    }
    Ok(())
}

struct FileStream {
    handle: HANDLE,
    mode: u32,
    name: Vec<u16>,
    // Serialize SetSize's seek/truncate/restore sequence with position changes.
    cursor: Mutex<()>,
}

impl Drop for FileStream {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.handle) };
    }
}

type Stream = *mut ComObj<FileStream>;

unsafe extern "win64" fn query_interface(
    this: Stream,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    com::qi_helper(this, iid, out, &[IID_IStream, IID_ISequentialStream])
}

unsafe extern "win64" fn read(
    this: Stream,
    buf: *mut c_void,
    size: u32,
    count: *mut u32,
) -> HRESULT {
    let stream = ComObj::inner(this);
    let _cursor = stream.cursor.lock().unwrap_or_else(|e| e.into_inner());
    let mut got = 0;
    if file::ReadFile(stream.handle, buf, size, &mut got, null_mut()) == FALSE {
        return S_FALSE;
    }
    if !count.is_null() {
        count.write_unaligned(got);
    }
    if got == size {
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn write(
    this: Stream,
    buf: *const c_void,
    size: u32,
    count: *mut u32,
) -> HRESULT {
    let stream = ComObj::inner(this);
    if stream.mode & 0xf == STGM_READ {
        return STG_E_ACCESSDENIED;
    }
    let _cursor = stream.cursor.lock().unwrap_or_else(|e| e.into_inner());
    let mut written = 0;
    if file::WriteFile(stream.handle, buf, size, &mut written, null_mut()) == FALSE {
        return win32_error(crate::teb::last_error());
    }
    if !count.is_null() {
        count.write_unaligned(written);
    }
    S_OK
}

unsafe extern "win64" fn seek(this: Stream, distance: i64, origin: u32, out: *mut u64) -> HRESULT {
    let stream = ComObj::inner(this);
    let _cursor = stream.cursor.lock().unwrap_or_else(|e| e.into_inner());
    let mut position = 0;
    if file::SetFilePointerEx(stream.handle, distance, &mut position, origin) == FALSE {
        return win32_error(crate::teb::last_error());
    }
    if !out.is_null() {
        out.write_unaligned(position as u64);
    }
    S_OK
}

unsafe extern "win64" fn set_size(this: Stream, size: u64) -> HRESULT {
    let stream = ComObj::inner(this);
    let _cursor = stream.cursor.lock().unwrap_or_else(|e| e.into_inner());
    let mut original = 0;
    if file::SetFilePointerEx(stream.handle, 0, &mut original, FILE_CURRENT) == FALSE
        || file::SetFilePointerEx(stream.handle, size as i64, null_mut(), FILE_BEGIN) == FALSE
    {
        return E_FAIL;
    }
    // Wine compares the entire mode here. Plain STGM_READ changes only the
    // cursor. Other read-only modes must never truncate via a writable host fd.
    if stream.mode == STGM_READ {
        return S_OK;
    }
    if stream.mode & 0xf == STGM_READ
        || file::SetEndOfFile(stream.handle) == FALSE
        || file::SetFilePointerEx(stream.handle, original, null_mut(), FILE_BEGIN) == FALSE
    {
        return E_FAIL;
    }
    S_OK
}

unsafe extern "win64" fn copy_to(
    this: Stream,
    dest: *mut c_void,
    mut size: u64,
    read_count: *mut u64,
    written_count: *mut u64,
) -> HRESULT {
    if !read_count.is_null() {
        read_count.write_unaligned(0);
    }
    if !written_count.is_null() {
        written_count.write_unaligned(0);
    }
    if dest.is_null() {
        return S_OK;
    }
    let mut buf = [0u8; 1024];
    let mut hr = S_OK;
    while size != 0 {
        let wanted = size.min(buf.len() as u64) as u32;
        let mut got = 0;
        hr = read(this, buf.as_mut_ptr().cast(), wanted, &mut got);
        if hr < 0 || got == 0 {
            break;
        }
        if !read_count.is_null() {
            read_count.write_unaligned(read_count.read_unaligned().wrapping_add(got as u64));
        }
        // The destination may be a translated guest object, including a
        // reentrant one. read() released the cursor before this callback.
        let mut sent = 0u32;
        hr = com::com_call_slot(
            dest,
            4,
            buf.as_ptr() as u64,
            got as u64,
            &mut sent as *mut u32 as u64,
        );
        if !written_count.is_null() {
            written_count.write_unaligned(written_count.read_unaligned().wrapping_add(sent as u64));
        }
        // Wine returns the last Write result for a nonempty short final read.
        if hr < 0 || sent != wanted {
            break;
        }
        size -= u64::from(wanted);
    }
    hr
}

unsafe extern "win64" fn commit(this: Stream, _flags: u32) -> HRESULT {
    let stream = ComObj::inner(this);
    // Writes are direct. There is no transaction or read-only state to flush.
    if stream.mode & 0xf != STGM_READ && file::FlushFileBuffers(stream.handle) == FALSE {
        return win32_error(crate::teb::last_error());
    }
    S_OK
}

// These operations are explicitly unsupported by the Shell file stream.
unsafe extern "win64" fn revert(_this: Stream) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn region(_this: Stream, _offset: u64, _size: u64, _kind: u32) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn clone_stream(_this: Stream, out: *mut *mut c_void) -> HRESULT {
    com::write_null_out(out);
    E_NOTIMPL
}

#[repr(C)]
#[derive(Default)]
struct ByHandleFileInformation {
    _attributes: u32,
    creation: FILETIME,
    access: FILETIME,
    write: FILETIME,
    _volume_serial: u32,
    size_high: u32,
    size_low: u32,
    _links_and_index: [u32; 3],
}
const _: () = assert!(std::mem::size_of::<ByHandleFileInformation>() == 52);

unsafe extern "win64" fn stat(this: Stream, out: *mut STATSTG, flags: u32) -> HRESULT {
    if out.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    let stream = ComObj::inner(this);
    let mut info = ByHandleFileInformation::default();
    if file::GetFileInformationByHandle(stream.handle, std::ptr::addr_of_mut!(info).cast()) == FALSE
    {
        return win32_error(crate::teb::last_error());
    }
    let mut name = null_mut();
    if flags & STATFLAG_NONAME == 0 {
        name = CoTaskMemAlloc(stream.name.len() * 2).cast::<u16>();
        if name.is_null() {
            return E_OUTOFMEMORY;
        }
        std::ptr::copy_nonoverlapping(stream.name.as_ptr(), name, stream.name.len());
    }
    // The file variant reports type zero and IID_IStream, unlike the Shell
    // memory stream, which reports STGTY_STREAM and a null CLSID.
    out.write_unaligned(STATSTG {
        pwcs_name: name,
        cb_size: (u64::from(info.size_high) << 32) | u64::from(info.size_low),
        mtime: info.write,
        ctime: info.creation,
        atime: info.access,
        grf_mode: stream.mode,
        clsid: IID_IStream,
        ..STATSTG::default()
    });
    S_OK
}

static TABLE: OnceLock<[usize; 14]> = OnceLock::new();

pub(crate) fn is_file_stream_table(ptr: *const usize) -> bool {
    TABLE.get().is_some_and(|table| table.as_ptr() == ptr)
}

fn vtable() -> *const usize {
    let slots = TABLE.get_or_init(|| {
        [
            query_interface as *const () as usize,
            com::com_add_ref::<FileStream> as *const () as usize,
            com::com_release::<FileStream> as *const () as usize,
            read as *const () as usize,
            write as *const () as usize,
            seek as *const () as usize,
            set_size as *const () as usize,
            copy_to as *const () as usize,
            commit as *const () as usize,
            revert as *const () as usize,
            region as *const () as usize,
            region as *const () as usize,
            stat as *const () as usize,
            clone_stream as *const () as usize,
        ]
    });
    unsafe { com::register_host_vtable(IID_IStream, slots.as_ptr(), slots.len()) };
    slots.as_ptr()
}

pub unsafe extern "win64" fn SHCreateStreamOnFileEx(
    path: *const u16,
    mode: u32,
    attributes: u32,
    create: BOOL,
    template: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    if path.is_null() || out.is_null() || !template.is_null() {
        return E_INVALIDARG;
    }
    out.write_unaligned(null_mut());
    let access = match mode & 0xf {
        STGM_READ => GENERIC_READ,
        // Shell STGM_WRITE streams can also read.
        STGM_WRITE | STGM_READWRITE => GENERIC_READ | GENERIC_WRITE,
        _ => return E_INVALIDARG,
    };
    let share = match mode & 0xf0 {
        0 | STGM_SHARE_DENY_NONE => FILE_SHARE_READ | FILE_SHARE_WRITE,
        STGM_SHARE_DENY_READ => FILE_SHARE_WRITE,
        STGM_SHARE_DENY_WRITE => FILE_SHARE_READ,
        STGM_SHARE_EXCLUSIVE => 0,
        _ => return E_INVALIDARG,
    };
    let (access, disposition) = match mode & 0xf000 {
        0 if create != FALSE => (access, CREATE_NEW),
        0 => (access, OPEN_EXISTING),
        // Defer CREATE_ALWAYS's destructive step until the share check on the
        // live descriptor. Write and SetSize still enforce the caller's mode.
        STGM_CREATE => (access | GENERIC_WRITE, OPEN_ALWAYS),
        _ => return E_INVALIDARG,
    };
    let mut name = crate::strings::read_wide_units_z(path, MAX_PATH_UNITS);
    if name.is_empty() || name.len() == MAX_PATH_UNITS {
        crate::teb::set_last_error(err::ERROR_PATH_NOT_FOUND);
        return win32_error(err::ERROR_PATH_NOT_FOUND);
    }
    name.push(0);
    let handle = file::CreateFileW(
        name.as_ptr(),
        access,
        share,
        null_mut(),
        disposition,
        attributes,
        null_mut(),
    );
    if handle == INVALID_HANDLE_VALUE {
        return win32_error(crate::teb::last_error());
    }
    if let Err(code) = prepare_stream(handle, disposition == OPEN_ALWAYS) {
        if attributes & FILE_FLAG_DELETE_ON_CLOSE != 0 {
            // Opening failed, so closing this temporary handle must not
            // trigger deletion of an incompatible alias.
            file::SetFileInformationByHandle(handle, 4, &0u8, 1);
        }
        CloseHandle(handle);
        crate::teb::set_last_error(code);
        return win32_error(code);
    }
    let stream = FileStream {
        handle,
        mode,
        name,
        cursor: Mutex::new(()),
    };
    out.write_unaligned(ComObj::new(vtable(), stream).cast());
    S_OK
}

pub unsafe extern "win64" fn SHCreateStreamOnFileW(
    path: *const u16,
    mode: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    if path.is_null()
        || out.is_null()
        || mode & (STGM_CONVERT | STGM_DELETEONRELEASE | STGM_TRANSACTED) != 0
    {
        return E_INVALIDARG;
    }
    SHCreateStreamOnFileEx(path, mode, 0, FALSE, null_mut(), out)
}

pub unsafe extern "win64" fn SHCreateStreamOnFileA(
    path: *const u8,
    mode: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    if path.is_null() {
        return win32_error(err::ERROR_PATH_NOT_FOUND);
    }
    // A sequence this large cannot fit an NT path even at four bytes per code point.
    let bytes = crate::strings::read_ansi_bytes_z(path, MAX_PATH_UNITS * 4);
    let mut wide = match mb_to_wide(0, 0, &bytes) {
        Ok(wide) => wide,
        Err(e) => return win32_error(e),
    };
    wide.push(0);
    SHCreateStreamOnFileW(wide.as_ptr(), mode, out)
}

/// Translate COM `STGM_*` flags into `CreateFile` access, share mode, and
/// creation disposition parameters (SHCORE #104, SHLWAPI #486).
/// Matches `SHCreateStreamOnFileEx` (Wine 12 `dlls/shcore/main.c` and
/// Airesoft `_ModeToCreateFileFlags@20`).
pub(in crate::misc) unsafe extern "win64" fn ModeToCreateFileFlags(
    mode: u32,
    create: BOOL,
    desired_access: *mut u32,
    share_mode: *mut u32,
    disposition: *mut u32,
) -> HRESULT {
    use crate::misc::shell32::accessible;
    if !accessible(desired_access, 1, true)
        || !accessible(share_mode, 1, true)
        || !accessible(disposition, 1, true)
    {
        return E_POINTER;
    }
    if mode & !0x0000_f0ff != 0 {
        return E_INVALIDARG;
    }
    let access = match mode & 0xf {
        STGM_READ => GENERIC_READ,
        STGM_WRITE | STGM_READWRITE => GENERIC_READ | GENERIC_WRITE,
        _ => return E_INVALIDARG,
    };
    let share = match mode & 0xf0 {
        0 | STGM_SHARE_DENY_NONE => FILE_SHARE_READ | FILE_SHARE_WRITE,
        STGM_SHARE_DENY_READ => FILE_SHARE_WRITE,
        STGM_SHARE_DENY_WRITE => FILE_SHARE_READ,
        STGM_SHARE_EXCLUSIVE => 0,
        _ => return E_INVALIDARG,
    };
    let disp = match mode & 0xf000 {
        0 if create != FALSE => CREATE_NEW,
        0 => OPEN_EXISTING,
        STGM_CREATE => CREATE_ALWAYS,
        _ => return E_INVALIDARG,
    };
    desired_access.write_unaligned(access);
    share_mode.write_unaligned(share);
    disposition.write_unaligned(disp);
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_qi, com_call_release, com_call_slot_raw, IID_IUnknown};
    use crate::strings::{from_wide, to_wide_z};
    use crate::types::{E_NOINTERFACE, TRUE};
    use std::ffi::CString;
    use std::path::PathBuf;

    struct Fixture {
        dir: PathBuf,
        guest: String,
        wide: Vec<u16>,
    }

    impl Fixture {
        fn new(tag: &str) -> Self {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let leaf = format!("shcore-{tag}-{}-{now}", std::process::id());
            let dir = std::env::temp_dir().join(&leaf);
            std::fs::create_dir(&dir).unwrap();
            let mount = format!("S:\\{leaf}");
            crate::path::add_mount(&mount, &dir);
            let guest = format!("{mount}\\stream-猫.bin");
            Self {
                dir,
                wide: to_wide_z(&guest),
                guest,
            }
        }

        fn host(&self) -> PathBuf {
            self.dir.join("stream-猫.bin")
        }

        unsafe fn open(&self, mode: u32) -> *mut c_void {
            let mut stream = null_mut();
            assert_eq!(
                SHCreateStreamOnFileW(self.wide.as_ptr(), mode, &mut stream),
                S_OK
            );
            assert!(!stream.is_null());
            stream
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.dir).unwrap();
        }
    }

    // Exercise the published COM table, including CopyTo's fifth Win64 argument.
    unsafe fn invoke(obj: *mut c_void, slot: usize, args: &[u64]) -> HRESULT {
        com_call_slot_raw(obj, slot, args).expect("missing file IStream slot") as HRESULT
    }

    unsafe fn position(obj: *mut c_void) -> u64 {
        let mut pos = u64::MAX;
        assert_eq!(
            invoke(
                obj,
                5,
                &[0, FILE_CURRENT as u64, std::ptr::addr_of_mut!(pos) as u64]
            ),
            S_OK
        );
        pos
    }

    #[test]
    fn file_stream_modes_creation_and_sharing() {
        unsafe {
            let f = Fixture::new("modes");
            let path = f.wide.as_ptr();
            let marker = std::ptr::dangling_mut::<u8>().cast::<c_void>();
            let mut out = marker;
            assert_eq!(
                SHCreateStreamOnFileA(std::ptr::null(), 0, &mut out),
                win32_error(err::ERROR_PATH_NOT_FOUND)
            );
            assert_eq!(
                SHCreateStreamOnFileW(std::ptr::null(), 0, &mut out),
                E_INVALIDARG
            );
            assert_eq!(SHCreateStreamOnFileW(path, 0, null_mut()), E_INVALIDARG);
            assert_eq!(
                SHCreateStreamOnFileEx(path, 0, 0, TRUE, marker, &mut out),
                E_INVALIDARG
            );
            for mode in [STGM_CONVERT, STGM_TRANSACTED, STGM_DELETEONRELEASE] {
                assert_eq!(SHCreateStreamOnFileW(path, mode, &mut out), E_INVALIDARG);
            }
            // These argument checks precede Ex's initialization of the output.
            assert_eq!(out, marker);
            for mode in [3, 8, 0x50, 0x2000, 0xf000] {
                out = marker;
                assert_eq!(
                    SHCreateStreamOnFileEx(path, mode, 0, TRUE, null_mut(), &mut out),
                    E_INVALIDARG
                );
                assert!(out.is_null());
            }
            assert_eq!(
                SHCreateStreamOnFileW([0u16].as_ptr(), 0, &mut out),
                win32_error(err::ERROR_PATH_NOT_FOUND)
            );
            assert_eq!(
                SHCreateStreamOnFileW(path, 0, &mut out),
                win32_error(err::ERROR_FILE_NOT_FOUND)
            );
            assert!(out.is_null());
            assert!(!f.host().exists());
            let overlong = vec![b'x' as u16; MAX_PATH_UNITS];
            assert_eq!(
                SHCreateStreamOnFileW(overlong.as_ptr(), STGM_CREATE, &mut out),
                win32_error(err::ERROR_PATH_NOT_FOUND)
            );
            assert!(out.is_null());

            let mode = STGM_READWRITE | STGM_TRANSACTED | STGM_DELETEONRELEASE;
            assert_eq!(
                SHCreateStreamOnFileEx(
                    path,
                    mode,
                    file::FILE_ATTRIBUTE_NORMAL,
                    TRUE,
                    null_mut(),
                    &mut out
                ),
                S_OK
            );
            assert_eq!(invoke(out, 4, &[b"keep".as_ptr() as u64, 4, 0]), S_OK);
            assert_eq!(com_call_release(out), 0);
            assert_eq!(
                SHCreateStreamOnFileEx(path, mode, 0, TRUE, null_mut(), &mut out),
                win32_error(err::ERROR_FILE_EXISTS)
            );
            assert!(out.is_null());
            let exclusive = f.open(STGM_SHARE_EXCLUSIVE);
            let alias = to_wide_z(&f.guest.to_ascii_uppercase().replace('\\', "/"));
            assert_eq!(
                SHCreateStreamOnFileW(alias.as_ptr(), STGM_CREATE | STGM_WRITE, &mut out),
                win32_error(err::ERROR_SHARING_VIOLATION)
            );
            assert!(out.is_null());
            assert_eq!(std::fs::read(f.host()).unwrap(), b"keep");
            assert_eq!(com_call_release(exclusive), 0);

            let reader = f.open(STGM_SHARE_DENY_WRITE);
            let reader2 = f.open(STGM_READ);
            assert_eq!(
                SHCreateStreamOnFileW(path, STGM_WRITE, &mut out),
                win32_error(err::ERROR_SHARING_VIOLATION)
            );
            assert_eq!(
                SHCreateStreamOnFileW(path, STGM_SHARE_DENY_READ, &mut out),
                win32_error(err::ERROR_SHARING_VIOLATION)
            );
            assert_eq!(com_call_release(reader), 0);
            assert_eq!(com_call_release(reader2), 0);
            let truncate = f.open(STGM_CREATE | STGM_WRITE);
            assert_eq!(std::fs::metadata(f.host()).unwrap().len(), 0);
            assert_eq!(com_call_release(truncate), 0);
        }
    }

    #[test]
    fn file_stream_sharing_protects_hardlinks_and_symlinks() {
        unsafe {
            for create in [false, true] {
                let f = Fixture::new("links");
                let exclusive = if create {
                    let obj = f.open(STGM_SHARE_EXCLUSIVE | STGM_CREATE | STGM_WRITE);
                    assert_eq!(invoke(obj, 4, &[b"keep".as_ptr() as u64, 4, 0]), S_OK);
                    obj
                } else {
                    std::fs::write(f.host(), b"keep").unwrap();
                    f.open(STGM_SHARE_EXCLUSIVE)
                };
                std::fs::hard_link(f.host(), f.dir.join("hard.bin")).unwrap();
                std::os::unix::fs::symlink(f.host(), f.dir.join("sym.bin")).unwrap();
                let (mount, _) = f.guest.rsplit_once('\\').unwrap();
                let mut out = null_mut();
                for alias in ["hard.bin", "sym.bin"] {
                    let name = to_wide_z(&format!("{mount}\\{alias}"));
                    out = exclusive;
                    assert_eq!(
                        SHCreateStreamOnFileW(name.as_ptr(), STGM_CREATE | STGM_WRITE, &mut out),
                        win32_error(err::ERROR_SHARING_VIOLATION),
                        "{alias} (created = {create})"
                    );
                    assert!(out.is_null());
                    assert_eq!(crate::teb::last_error(), err::ERROR_SHARING_VIOLATION);
                    assert_eq!(std::fs::read(f.host()).unwrap(), b"keep");
                }
                assert_eq!(com_call_release(exclusive), 0);
                let hard = to_wide_z(&format!("{mount}\\hard.bin"));
                assert_eq!(
                    SHCreateStreamOnFileW(hard.as_ptr(), STGM_CREATE | STGM_WRITE, &mut out),
                    S_OK
                );
                assert!(std::fs::read(f.host()).unwrap().is_empty());
                assert_eq!(com_call_release(out), 0);
            }
        }
    }

    #[test]
    fn file_stream_rechecks_descriptor_if_alias_appears_after_reservation() {
        unsafe {
            let f = Fixture::new("late-link");
            std::fs::write(f.host(), b"unchanged").unwrap();
            let exclusive = f.open(STGM_SHARE_EXCLUSIVE);
            let (mount, _) = f.guest.rsplit_once('\\').unwrap();
            let alias = format!("{mount}\\late.bin");
            let access = GENERIC_READ | GENERIC_WRITE;
            let share = FILE_SHARE_READ | FILE_SHARE_WRITE;
            assert!(!f.dir.join("late.bin").exists());
            // A second pathname now resolves to the exclusive stream's inode.
            std::fs::hard_link(f.host(), f.dir.join("late.bin")).unwrap();
            let path = to_wide_z(&alias);
            let open = || {
                file::CreateFileW(
                    path.as_ptr(),
                    access,
                    share,
                    null_mut(),
                    OPEN_ALWAYS,
                    0,
                    null_mut(),
                )
            };
            // The shared kernel reservation must reject the direct open
            // before the destructive step in prepare_stream could run.
            assert_eq!(open(), INVALID_HANDLE_VALUE);
            assert_eq!(crate::teb::last_error(), err::ERROR_SHARING_VIOLATION);
            assert_eq!(std::fs::read(f.host()).unwrap(), b"unchanged");
            assert_eq!(com_call_release(exclusive), 0);

            // Check the reverse direction and the lifetime of the lease.
            let handle = open();
            assert_ne!(handle, INVALID_HANDLE_VALUE);
            let mut denied = null_mut();
            assert_eq!(
                SHCreateStreamOnFileW(
                    f.wide.as_ptr(),
                    STGM_SHARE_EXCLUSIVE | STGM_CREATE,
                    &mut denied,
                ),
                win32_error(err::ERROR_SHARING_VIOLATION)
            );
            assert!(denied.is_null());
            assert_ne!(CloseHandle(handle), FALSE);
            assert_eq!(std::fs::read(f.host()).unwrap(), b"unchanged");
            let reopened = f.open(STGM_SHARE_EXCLUSIVE);
            // Simulate an external process replacing the original entry.
            // The old lease must follow the inode, not its old spelling.
            std::fs::remove_file(f.host()).unwrap();
            std::fs::write(f.host(), b"replacement").unwrap();
            let replacement = f.open(STGM_SHARE_EXCLUSIVE);
            assert_eq!(open(), INVALID_HANDLE_VALUE);
            assert_eq!(crate::teb::last_error(), err::ERROR_SHARING_VIOLATION);
            assert_eq!(com_call_release(reopened), 0);
            let old = open();
            assert_ne!(old, INVALID_HANDLE_VALUE);
            assert_ne!(CloseHandle(old), FALSE);
            assert_eq!(std::fs::read(f.host()).unwrap(), b"replacement");
            assert_eq!(std::fs::read(f.dir.join("late.bin")).unwrap(), b"unchanged");
            assert_eq!(com_call_release(replacement), 0);
        }
    }

    #[test]
    fn file_stream_unaligned_io_stat_and_interfaces() {
        unsafe {
            let f = Fixture::new("io");
            let mut unaligned = vec![0u16; f.wide.len() + 1];
            let path = unaligned.as_mut_ptr().cast::<u8>().add(1);
            std::ptr::copy_nonoverlapping(f.wide.as_ptr().cast::<u8>(), path, f.wide.len() * 2);
            let mut obj_bytes = [0xa5u8; 10];
            let out = obj_bytes.as_mut_ptr().add(1).cast::<*mut c_void>();
            let mode = STGM_CREATE | STGM_WRITE | STGM_SHARE_DENY_NONE;
            assert_eq!(SHCreateStreamOnFileW(path.cast(), mode, out), S_OK);
            let stream = out.read_unaligned();
            unaligned.fill(0);
            assert_eq!((obj_bytes[0], obj_bytes[9]), (0xa5, 0xa5));
            let registered =
                com::lookup_interface_by_host_vtbl(stream.cast::<*const usize>().read_unaligned())
                    .unwrap();
            assert_eq!(registered.iid, IID_IStream);
            for iid in [IID_IUnknown, IID_IStream, IID_ISequentialStream] {
                assert_eq!(com_call_qi(stream, &iid, out), S_OK);
                assert_eq!(out.read_unaligned(), stream);
                assert_eq!(com_call_release(stream), 1);
            }
            assert_eq!(com_call_qi(stream, &Guid::ZERO, out), E_NOINTERFACE);
            assert!(out.read_unaligned().is_null());

            let mut counts = [0xa5u8; 10];
            let count = counts.as_mut_ptr().add(1).cast::<u32>();
            assert_eq!(invoke(stream, 4, &[0, 0, count as u64]), S_OK);
            assert_eq!(count.read_unaligned(), 0);
            assert_eq!(
                invoke(stream, 4, &[b"abcdef".as_ptr() as u64, 6, count as u64]),
                S_OK
            );
            assert_eq!(count.read_unaligned(), 6);
            assert_eq!(counts[5], 0xa5);
            assert_eq!(invoke(stream, 8, &[0]), S_OK);
            let pos = count.cast::<u64>();
            assert_eq!(invoke(stream, 5, &[(-2i64) as u64, 2, pos as u64]), S_OK);
            assert_eq!(pos.read_unaligned(), 4);
            assert_eq!(invoke(stream, 5, &[0, 20, pos as u64]), E_INVALIDARG);
            assert_eq!(
                invoke(stream, 5, &[u64::MAX, 0, pos as u64]),
                win32_error(err::ERROR_NEGATIVE_SEEK)
            );
            assert_eq!(pos.read_unaligned(), 4);
            assert_eq!(invoke(stream, 3, &[0, 0, count as u64]), S_OK);
            assert_eq!(count.read_unaligned(), 0);
            let mut bytes = [0x5au8; 5];
            assert_eq!(
                invoke(
                    stream,
                    3,
                    &[bytes.as_mut_ptr().add(1) as u64, 3, count as u64]
                ),
                S_FALSE
            );
            assert_eq!(count.read_unaligned(), 2);
            assert_eq!(&bytes, b"ZefZZ");
            assert_eq!((counts[0], counts[9]), (0xa5, 0xa5));
            assert_eq!(invoke(stream, 5, &[(1u64 << 33) + 5, 0, pos as u64]), S_OK);
            assert_eq!(pos.read_unaligned(), (1u64 << 33) + 5);

            assert_eq!(invoke(stream, 12, &[0, 0]), STG_E_INVALIDPOINTER);
            let mut stat_bytes = [0xa5u8; 82];
            let p = stat_bytes.as_mut_ptr().add(1).cast::<STATSTG>();
            assert_eq!(invoke(stream, 12, &[p as u64, 0]), S_OK);
            let st = p.read_unaligned();
            assert_eq!(from_wide(st.pwcs_name), f.guest);
            crate::misc::ole32::CoTaskMemFree(st.pwcs_name.cast());
            assert_eq!(
                (st.ty, st.cb_size, st.grf_mode, st.clsid),
                (0, 6, mode, IID_IStream)
            );
            assert_ne!(st.mtime.to_u64(), 0);
            assert_eq!(
                (st.grf_locks_supported, st.grf_state_bits, st.reserved),
                (0, 0, 0)
            );
            assert_eq!(
                invoke(stream, 12, &[p as u64, STATFLAG_NONAME as u64]),
                S_OK
            );
            assert!(p.read_unaligned().pwcs_name.is_null());
            assert_eq!((stat_bytes[0], stat_bytes[81]), (0xa5, 0xa5));
            for slot in 9..=11 {
                assert_eq!(invoke(stream, slot, &[0, 0, 0]), E_NOTIMPL);
            }
            out.write_unaligned(stream);
            assert_eq!(invoke(stream, 13, &[out as u64]), E_NOTIMPL);
            assert!(out.read_unaligned().is_null());
            assert_eq!(com_call_release(stream), 0);
            assert_eq!(std::fs::read(f.host()).unwrap(), b"abcdef");
        }
    }

    #[test]
    fn file_stream_readonly_resize_and_write_cursor() {
        unsafe {
            let f = Fixture::new("size");
            std::fs::write(f.host(), b"abcdef").unwrap();
            let ansi = CString::new(f.guest.clone()).unwrap();
            let mut reader = null_mut();
            assert_eq!(
                SHCreateStreamOnFileA(ansi.as_ptr().cast(), STGM_READ, &mut reader),
                S_OK
            );
            let writer = f.open(STGM_WRITE);
            let mut untouched = 77u32;
            assert_eq!(
                invoke(reader, 4, &[0, 0, std::ptr::addr_of_mut!(untouched) as u64]),
                STG_E_ACCESSDENIED
            );
            assert_eq!(untouched, 77);
            assert_eq!(invoke(reader, 6, &[100]), S_OK);
            assert_eq!(position(reader), 100);
            assert_eq!(std::fs::metadata(f.host()).unwrap().len(), 6);
            assert_eq!(invoke(writer, 5, &[3, 0, 0]), S_OK);
            assert_eq!(invoke(writer, 6, &[2]), S_OK);
            assert_eq!(position(writer), 3);
            assert_eq!(std::fs::read(f.host()).unwrap(), b"ab");
            assert_eq!(invoke(writer, 6, &[5]), S_OK);
            assert_eq!(position(writer), 3);
            assert_eq!(std::fs::read(f.host()).unwrap(), b"ab\0\0\0");
            assert_eq!(invoke(writer, 6, &[u64::MAX]), E_FAIL);
            assert_eq!(position(writer), 3);
            assert_eq!(position(reader), 100);
            let mut st = STATSTG::default();
            assert_eq!(
                invoke(reader, 12, &[std::ptr::addr_of_mut!(st) as u64, 1]),
                S_OK
            );
            assert_eq!(st.cb_size, 5);
            assert_eq!(com_call_release(writer), 0);
            assert_eq!(com_call_release(reader), 0);
        }
    }

    #[test]
    fn file_stream_copy_short_read_eof_and_destination_failure() {
        unsafe {
            let src = Fixture::new("source");
            let dst = Fixture::new("destination");
            let payload: Vec<u8> = (0..1031).map(|i| (i % 251) as u8).collect();
            std::fs::write(src.host(), &payload).unwrap();
            let reader = src.open(STGM_READ);
            let writer = dst.open(STGM_CREATE | STGM_READWRITE);
            let mut counts = [0xa5u8; 18];
            let got = counts.as_mut_ptr().add(1).cast::<u64>();
            let sent = got.add(1);
            let copy = |dest: *mut c_void, size: u64| {
                invoke(reader, 7, &[dest as u64, size, got as u64, sent as u64])
            };
            assert_eq!(copy(null_mut(), 100), S_OK);
            assert_eq!(
                (
                    got.read_unaligned(),
                    sent.read_unaligned(),
                    position(reader)
                ),
                (0, 0, 0)
            );
            assert_eq!(copy(writer, u64::MAX), S_OK);
            assert_eq!((got.read_unaligned(), sent.read_unaligned()), (1031, 1031));
            assert_eq!(std::fs::read(dst.host()).unwrap(), payload);
            assert_eq!(copy(writer, 10), S_FALSE);
            assert_eq!((got.read_unaligned(), sent.read_unaligned()), (0, 0));
            assert_eq!(invoke(reader, 5, &[0, 0, 0]), S_OK);
            assert_eq!(copy(reader, 7), STG_E_ACCESSDENIED);
            assert_eq!((got.read_unaligned(), sent.read_unaligned()), (7, 0));
            assert_eq!((counts[0], counts[17]), (0xa5, 0xa5));
            assert_eq!(com_call_release(writer), 0);
            assert_eq!(com_call_release(reader), 0);
        }
    }

    #[test]
    fn file_stream_delete_on_close_observes_final_reference() {
        unsafe {
            let f = Fixture::new("delete");
            let mut out = null_mut();
            assert_eq!(
                SHCreateStreamOnFileEx(
                    f.wide.as_ptr(),
                    STGM_WRITE,
                    FILE_FLAG_DELETE_ON_CLOSE,
                    TRUE,
                    null_mut(),
                    &mut out
                ),
                S_OK
            );
            let stream = out;
            assert_eq!(com::com_call_add_ref(stream), 2);
            assert_eq!(com_call_release(stream), 1);
            assert!(f.host().exists());
            assert_eq!(
                SHCreateStreamOnFileW(f.wide.as_ptr(), STGM_READ, &mut out),
                win32_error(err::ERROR_SHARING_VIOLATION)
            );
            assert!(out.is_null());
            assert_eq!(com_call_release(stream), 0);
            assert!(!f.host().exists());
        }
    }

    #[test]
    fn file_stream_copy_reports_partial_reentrant_writes() {
        struct Sink {
            reader: *mut c_void,
            observed: Mutex<Option<(u64, [u8; 3])>>,
        }

        unsafe extern "win64" fn short_write(
            this: *mut ComObj<Sink>,
            data: *const u8,
            len: u32,
            written: *mut u32,
        ) -> HRESULT {
            if len < 3 || written.is_null() || data.is_null() {
                return E_INVALIDARG;
            }
            // Reenter the source through IStream::Seek during the callback.
            let sink = ComObj::inner(this);
            let mut pos = 0u64;
            let hr = com::com_call_slot(
                sink.reader,
                5,
                0,
                FILE_CURRENT as u64,
                std::ptr::addr_of_mut!(pos) as u64,
            );
            if hr < 0 {
                return hr;
            }
            *sink.observed.lock().unwrap() = Some((pos, data.cast::<[u8; 3]>().read_unaligned()));
            written.write_unaligned(3);
            S_OK
        }

        unsafe {
            let f = Fixture::new("reentry");
            std::fs::write(f.host(), b"abcdefgh").unwrap();
            let reader = f.open(STGM_READ);
            let slots = com::register_vtable([0, 0, 0, 0, short_write as *const () as usize]);
            let sink = ComObj::new(
                slots.as_ptr(),
                Sink {
                    reader,
                    observed: Mutex::new(None),
                },
            );
            let (mut got, mut sent) = (0u64, 0u64);
            assert_eq!(
                invoke(
                    reader,
                    7,
                    &[
                        sink as u64,
                        6,
                        std::ptr::addr_of_mut!(got) as u64,
                        std::ptr::addr_of_mut!(sent) as u64
                    ]
                ),
                S_OK
            );
            assert_eq!((got, sent), (6, 3));
            assert_eq!(
                *ComObj::inner(sink).observed.lock().unwrap(),
                Some((6, *b"abc"))
            );
            assert_eq!(ComObj::release(sink), 0);
            assert_eq!(com_call_release(reader), 0);
        }
    }

    #[test]
    fn file_stream_respects_guest_write_protection() {
        unsafe {
            let f = Fixture::new("protected");
            // Register before creation to avoid retaining an inode in the global
            // protection set after this temporary directory is removed.
            crate::path::protect_native_file(&f.host());
            let mut out = null_mut();
            let mode = STGM_CREATE | STGM_READWRITE;
            assert_eq!(
                SHCreateStreamOnFileW(f.wide.as_ptr(), mode, &mut out),
                win32_error(err::ERROR_ACCESS_DENIED)
            );
            assert!(out.is_null());
            assert!(!f.host().exists());
            std::fs::write(f.host(), b"untouched").unwrap();
            assert_eq!(
                SHCreateStreamOnFileW(f.wide.as_ptr(), STGM_CREATE, &mut out),
                win32_error(err::ERROR_ACCESS_DENIED)
            );
            assert!(out.is_null());
            let reader = f.open(STGM_READ);
            assert_eq!(com_call_release(reader), 0);
            assert_eq!(std::fs::read(f.host()).unwrap(), b"untouched");
        }
    }

    #[test]
    fn mode_to_create_file_flags_translates_stgm_modes_and_validates_args() {
        assert_eq!(
            crate::lookup_ordinal("shcore.dll", 104),
            Some(ModeToCreateFileFlags as *const ())
        );
        assert_eq!(
            crate::lookup_ordinal("shlwapi.dll", 486),
            Some(ModeToCreateFileFlags as *const ())
        );
        assert!(crate::lookup("shcore.dll", "ModeToCreateFileFlags").is_none());
        assert!(crate::lookup("shlwapi.dll", "ModeToCreateFileFlags").is_none());
        assert!(crate::lookup("shcore.dll", "#104").is_none());
        assert!(crate::lookup("shlwapi.dll", "#486").is_none());

        unsafe {
            let mut raw = [0xaau8; 18];
            let access = raw.as_mut_ptr().add(1).cast::<u32>();
            let share = raw.as_mut_ptr().add(7).cast::<u32>();
            let disp = raw.as_mut_ptr().add(13).cast::<u32>();

            assert_eq!(
                ModeToCreateFileFlags(STGM_READ | STGM_SHARE_DENY_WRITE, FALSE, access, share, disp),
                S_OK
            );
            assert_eq!(access.read_unaligned(), GENERIC_READ);
            assert_eq!(share.read_unaligned(), FILE_SHARE_READ);
            assert_eq!(disp.read_unaligned(), OPEN_EXISTING);
            assert_eq!((raw[0], raw[5], raw[6], raw[11], raw[12], raw[17]), (0xaa, 0xaa, 0xaa, 0xaa, 0xaa, 0xaa));

            assert_eq!(
                ModeToCreateFileFlags(STGM_WRITE | STGM_SHARE_DENY_READ, TRUE, access, share, disp),
                S_OK
            );
            assert_eq!(access.read_unaligned(), GENERIC_READ | GENERIC_WRITE);
            assert_eq!(share.read_unaligned(), FILE_SHARE_WRITE);
            assert_eq!(disp.read_unaligned(), CREATE_NEW);

            assert_eq!(
                ModeToCreateFileFlags(STGM_READWRITE | STGM_SHARE_EXCLUSIVE | STGM_CREATE, FALSE, access, share, disp),
                S_OK
            );
            assert_eq!(access.read_unaligned(), GENERIC_READ | GENERIC_WRITE);
            assert_eq!(share.read_unaligned(), 0);
            assert_eq!(disp.read_unaligned(), CREATE_ALWAYS);

            assert_eq!(
                ModeToCreateFileFlags(STGM_READ | STGM_SHARE_DENY_NONE, FALSE, access, share, disp),
                S_OK
            );
            assert_eq!(share.read_unaligned(), FILE_SHARE_READ | FILE_SHARE_WRITE);

            // Invalid or unsupported flag bits leave caller outputs untouched.
            access.write_unaligned(0x1111_2222);
            share.write_unaligned(0x3333_4444);
            disp.write_unaligned(0x5555_6666);
            for bad in [
                3u32,
                0x50,
                0x0100,
                0x2000,
                STGM_TRANSACTED,
                STGM_CONVERT,
                0x0004_0000, // STGM_PRIORITY
                STGM_DELETEONRELEASE,
                0x8000_0000,
                STGM_READWRITE | STGM_SHARE_EXCLUSIVE | STGM_TRANSACTED,
            ] {
                assert_eq!(ModeToCreateFileFlags(bad, FALSE, access, share, disp), E_INVALIDARG);
            }
            assert_eq!(access.read_unaligned(), 0x1111_2222);
            assert_eq!(share.read_unaligned(), 0x3333_4444);
            assert_eq!(disp.read_unaligned(), 0x5555_6666);

            // Null or invalid output pointers fail with E_POINTER.
            assert_eq!(ModeToCreateFileFlags(STGM_READ, FALSE, null_mut(), share, disp), E_POINTER);
            assert_eq!(ModeToCreateFileFlags(STGM_READ, FALSE, access, null_mut(), disp), E_POINTER);
            assert_eq!(ModeToCreateFileFlags(STGM_READ, FALSE, access, share, null_mut()), E_POINTER);
        }
    }
}
