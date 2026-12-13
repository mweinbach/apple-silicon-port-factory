//! Native regular-file flushes and page-vector I/O on caller-opened files.
//!
//! Adapted from Wine 12.0-rc2 dlls/ntdll/unix/file.c (NtReadFileScatter,
//! NtWriteFileGather, NtFlushBuffersFile[Ex], file_complete_async) and include/winternl.h.
//! Copyright 1993 Erik Bos, 2003 Eric Pouech, 1996, 2004 Alexandre Julliard.
//! Callback contract from dlls/ntdll/threadpool.c, Copyright 2006
//! Robert Shearman, 2014-2016 Sebastian Lackner.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{
    validate_optional_event, STATUS_ACCESS_VIOLATION, STATUS_INVALID_HANDLE,
    STATUS_INVALID_PARAMETER, STATUS_NOT_SUPPORTED, STATUS_OBJECT_TYPE_MISMATCH, STATUS_SUCCESS,
};
use crate::kernel32::{file, memory};
use crate::types::{HANDLE, NTSTATUS};
use std::ffi::c_void;

unsafe fn transfer(
    read: bool,
    handle: HANDLE,
    event: HANDLE,
    apc: *const c_void,
    context: *mut c_void,
    iosb: *mut u8,
    segments: *const u64,
    length: u32,
    offset: *const i64,
) -> NTSTATUS {
    // Gather checks whole 4 KiB guest pages before touching the IOSB.
    if !read && length % 4096 != 0 {
        return STATUS_INVALID_PARAMETER;
    }
    if iosb.is_null() || memory::inaccessible(iosb as usize, 16, true).is_some() {
        return STATUS_ACCESS_VIOLATION;
    }
    let Some(file) = file::get_file(handle) else {
        return if crate::handles::get(handle).is_some() {
            STATUS_OBJECT_TYPE_MISMATCH
        } else {
            STATUS_INVALID_HANDLE
        };
    };
    // A native APC receives full-width (context, IOSB, reserved). The
    // runtime's Win32 completion APC instead passes two DWORDs first.
    // Reject before making any changes to the file, pages or event.
    if !apc.is_null() || file.host_path.is_none() {
        return STATUS_NOT_SUPPORTED;
    }
    if offset.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let mut bytes = [0u8; 8];
    if !memory::guest_io_accessible(offset as usize, 8, false)
        || memory::read_guest_io_bytes(offset.cast(), &mut bytes).is_err()
    {
        return STATUS_ACCESS_VIOLATION;
    }
    let Ok(position) = u64::try_from(i64::from_le_bytes(bytes)) else {
        return STATUS_INVALID_PARAMETER;
    };
    // Win32 callers can tag their event's low bit and pass a null completion
    // context. The native completion value is independent of the event.
    let event = match validate_optional_event(((event as usize) & !1) as HANDLE) {
        Ok(event) => event,
        Err(status) => return status,
    };
    let (status, transferred) =
        match file::scatter_gather_io(&file, read, segments, length, position) {
            Ok(result) => result,
            Err(status) => return status as NTSTATUS,
        };
    if !read && status != file::STATUS_SUCCESS {
        return status as NTSTATUS;
    }
    // Wine completes these positional calls inline. Reads report pending
    // even for EOF and still notify skip-on-success completion ports.
    // Unlike OVERLAPPED, the NT block has no offset or event fields.
    file::complete_native_file_io(
        &file,
        event,
        iosb,
        context as usize,
        status,
        transferred,
        !read,
    );
    if read {
        file::STATUS_PENDING as NTSTATUS
    } else {
        STATUS_SUCCESS
    }
}

pub unsafe extern "win64" fn NtReadFileScatter(
    file: HANDLE,
    event: HANDLE,
    apc_routine: *const c_void,
    apc_context: *mut c_void,
    io_status_block: *mut u8,
    segments: *const u64,
    length: u32,
    byte_offset: *const i64,
    _key: *const u32,
) -> NTSTATUS {
    transfer(
        true,
        file,
        event,
        apc_routine,
        apc_context,
        io_status_block,
        segments,
        length,
        byte_offset,
    )
}

pub unsafe extern "win64" fn NtWriteFileGather(
    file: HANDLE,
    event: HANDLE,
    apc_routine: *const c_void,
    apc_context: *mut c_void,
    io_status_block: *mut u8,
    segments: *const u64,
    length: u32,
    byte_offset: *const i64,
    _key: *const u32,
) -> NTSTATUS {
    transfer(
        false,
        file,
        event,
        apc_routine,
        apc_context,
        io_status_block,
        segments,
        length,
        byte_offset,
    )
}

type IoCallback = unsafe extern "win64" fn(u32, u32, *mut c_void);

// Pin one regular, guest-opened file through native registration. The
// metadata query acts on the open file itself without following a path.
fn guest_file(handle: HANDLE) -> Result<std::sync::Arc<file::FileObj>, NTSTATUS> {
    let Some(file) = file::get_file(handle) else {
        return Err(if crate::handles::get(handle).is_some() {
            STATUS_OBJECT_TYPE_MISMATCH
        } else {
            STATUS_INVALID_HANDLE
        });
    };
    if file.kind != file::FileKind::Disk
        || file.host_path.is_none()
        || !file
            .file()
            .metadata()
            .is_ok_and(|metadata| metadata.is_file())
    {
        return Err(STATUS_NOT_SUPPORTED);
    }
    Ok(file)
}

pub(super) fn completion_file(handle: HANDLE) -> Result<std::sync::Arc<file::FileObj>, NTSTATUS> {
    const FILE_FLAG_OVERLAPPED: u32 = 0x4000_0000;
    let file = guest_file(handle)?;
    if file.flags & FILE_FLAG_OVERLAPPED == 0 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    Ok(file)
}

// As in Wine's iocp_poller the callback receives a Win32 error, a DWORD
// transfer count (zero on failure), and the original full-width context.
// The registration function itself returns an NTSTATUS.
pub unsafe extern "win64" fn RtlSetIoCompletionCallback(
    file: HANDLE,
    callback: Option<IoCallback>,
    flags: u32,
) -> NTSTATUS {
    let Some(callback) = callback else {
        return STATUS_INVALID_PARAMETER;
    };
    let file = match completion_file(file) {
        Ok(file) => file,
        Err(status) => return status,
    };
    match file::bind_regular_file_callback(&file, callback as *const c_void, flags) {
        Ok(()) => STATUS_SUCCESS,
        Err(error) => file::win32_to_ntstatus(error) as NTSTATUS,
    }
}

pub unsafe extern "win64" fn NtFlushBuffersFile(handle: HANDLE, iosb: *mut u8) -> NTSTATUS {
    NtFlushBuffersFileEx(handle, 0, std::ptr::null(), 0, iosb)
}

pub unsafe extern "win64" fn NtFlushBuffersFileEx(
    handle: HANDLE,
    flags: u32,
    params: *const c_void,
    size: u32,
    iosb: *mut u8,
) -> NTSTATUS {
    if !params.is_null() || size != 0 {
        return STATUS_INVALID_PARAMETER;
    }
    // PHNT ntioapi.h FLUSH_FLAGS_FILE_DATA_SYNC_ONLY. The separate
    // FILE_DATA_ONLY and NO_SYNC forms expressly request no storage
    // synchronization, which neither File::sync_data nor sync_all provides.
    let data_only = match flags {
        0 => false,
        4 => true,
        1..=3 => return STATUS_NOT_SUPPORTED,
        _ => return STATUS_INVALID_PARAMETER,
    };
    if !memory::guest_io_accessible(iosb as usize, 16, true) {
        return STATUS_ACCESS_VIOLATION;
    }
    let file = match guest_file(handle) {
        Ok(file) if !file.win_path.is_empty() => file,
        Ok(_) => return STATUS_NOT_SUPPORTED,
        Err(status) => return status,
    };
    // Recheck the pinned descriptor in case the backing moved after open.
    use std::os::fd::AsRawFd;
    if crate::path::is_protected_fd(file.file().as_raw_fd()) {
        return super::STATUS_ACCESS_DENIED;
    }
    // Rejected handles and insufficient rights do not complete an I/O
    // request. Preserve the caller's IOSB in those cases.
    let status = match file::flush_regular_file(&file, data_only) {
        Ok(()) => STATUS_SUCCESS,
        Err(5) => return super::STATUS_ACCESS_DENIED,
        Err(6) => return STATUS_INVALID_HANDLE,
        Err(8) => super::STATUS_NO_MEMORY,
        Err(112) => 0xc000_007fu32 as i32, // STATUS_DISK_FULL
        Err(code) => file::win32_to_ntstatus(code) as NTSTATUS,
    };
    // IO_STATUS_BLOCK.Status occupies four bytes of the pointer-sized
    // union. Its upper half is not a second status field.
    if memory::write_guest_io_bytes(iosb.add(8), &0usize.to_le_bytes()).is_err()
        || memory::write_guest_io_bytes(iosb, &status.to_le_bytes()).is_err()
    {
        return STATUS_ACCESS_VIOLATION;
    }
    status
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::threads::{CreateEventW, ResetEvent, SetEvent, WaitForSingleObject};
    use crate::ntdll::{
        nt_query_information_file, NtClose, NtCreateFile, NtOpenFile, STATUS_ACCESS_DENIED,
        STATUS_END_OF_FILE, UNICODE_STRING,
    };
    use crate::types::{err, FALSE, TRUE, WAIT_OBJECT_0, WAIT_TIMEOUT};
    use std::os::unix::fs::DirBuilderExt;
    use std::ptr::{null, null_mut};
    use std::sync::{Condvar, Mutex};
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    const PENDING: NTSTATUS = file::STATUS_PENDING as NTSTATUS;
    const NO_BUFFERING: u32 = 0x8;
    const SYNCHRONOUS: u32 = 0x20;
    const RW: u32 = 0xc010_0000;
    const KEY: usize = 0x1593_0000_7468_2200;

    #[repr(align(4096))]
    struct Page([u8; 4096]);

    struct Scratch {
        _mount: crate::path::tests::ScopedMountGuard,
        root: std::path::PathBuf,
    }

    impl Scratch {
        fn new() -> Self {
            let stamp = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let root =
                std::env::temp_dir().join(format!("nt-vector-{}-{stamp}", std::process::id()));
            std::fs::DirBuilder::new()
                .mode(0o700)
                .create(&root)
                .unwrap();
            Self {
                _mount: crate::path::tests::scoped_mount_for_test(r"Q:\nt-vector", &root),
                root,
            }
        }

        unsafe fn open(&self, create: bool, access: u32, mode: u32) -> OwnedHandle {
            let mut wide: Vec<u16> = r"\??\Q:\nt-vector\pages".encode_utf16().collect();
            let name = UNICODE_STRING {
                len: (wide.len() * 2) as u16,
                max: (wide.len() * 2) as u16,
                buf: wide.as_mut_ptr(),
            };
            let mut attributes = [0u8; 48];
            let attr = attributes.as_mut_ptr();
            attr.cast::<u32>().write_unaligned(48);
            attr.add(16)
                .cast::<*const UNICODE_STRING>()
                .write_unaligned(&name);
            let mut iosb = [0u8; 16];
            let mut h = null_mut();
            let options = mode | 0x40; // FILE_NON_DIRECTORY_FILE
            let status = if create {
                NtCreateFile(
                    &mut h,
                    access,
                    attr.cast(),
                    iosb.as_mut_ptr(),
                    null(),
                    0x80,
                    7,
                    2,
                    options,
                    null_mut(),
                    0,
                )
            } else {
                NtOpenFile(&mut h, access, attr.cast(), iosb.as_mut_ptr(), 7, options)
            };
            assert_eq!(status, STATUS_SUCCESS);
            assert!(!h.is_null());
            let handle = OwnedHandle(h);
            let mut info = [0u8; 512];
            for (class, index) in [(16, 0), (18, 88)] {
                assert_eq!(
                    nt_query_information_file(h, iosb.as_mut_ptr(), info.as_mut_ptr(), 512, class),
                    STATUS_SUCCESS
                );
                assert_eq!(
                    info.as_ptr().add(index).cast::<u32>().read_unaligned(),
                    mode
                );
            }
            handle
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(self.root.join("pages"));
            let _ = std::fs::remove_dir(&self.root);
        }
    }

    struct OwnedHandle(HANDLE);

    impl Drop for OwnedHandle {
        fn drop(&mut self) {
            unsafe {
                NtClose(self.0);
            }
        }
    }

    fn check_iosb(raw: &[u8; 18], status: NTSTATUS, transferred: usize) {
        assert_eq!(i32::from_le_bytes(raw[1..5].try_into().unwrap()), status);
        assert_eq!(
            usize::from_le_bytes(raw[9..17].try_into().unwrap()),
            transferred
        );
        assert_eq!((raw[0], raw[17]), (0x6d, 0x6d));
        assert_eq!(&raw[5..9], &[0x6d; 4]);
    }

    type VectorIo = unsafe extern "win64" fn(
        HANDLE,
        HANDLE,
        *const c_void,
        *mut c_void,
        *mut u8,
        *const u64,
        u32,
        *const i64,
        *const u32,
    ) -> NTSTATUS;

    #[derive(Clone, Copy)]
    struct Request {
        file: HANDLE,
        event: HANDLE,
        apc: *const c_void,
        context: HANDLE,
        io: *mut u8,
        list: *const u64,
        offset: *const i64,
    }

    impl Request {
        unsafe fn submit(self, operation: VectorIo, bytes: u32) -> NTSTATUS {
            operation(
                self.file,
                self.event,
                self.apc,
                self.context,
                self.io,
                self.list,
                bytes,
                self.offset,
                null(),
            )
        }
    }

    #[test]
    fn native_vector_file_signatures_match_the_direct_exports() {
        let read: VectorIo = NtReadFileScatter;
        let write: VectorIo = NtWriteFileGather;
        let bind: unsafe extern "win64" fn(HANDLE, Option<IoCallback>, u32) -> NTSTATUS =
            RtlSetIoCompletionCallback;
        for (name, expected) in [
            ("NtReadFileScatter", read as *const ()),
            ("NtWriteFileGather", write as *const ()),
            ("RtlSetIoCompletionCallback", bind as *const ()),
        ] {
            let direct = crate::ntdll::EXPORTS
                .iter()
                .find(|entry| entry.name == name)
                .unwrap();
            assert_eq!(direct.ptr.0, expected);
            assert_eq!(crate::lookup("ntdll.dll", name), Some(expected));
        }
    }

    #[test]
    fn gather_and_scatter_publish_a_separate_iosb_event_and_completion_context() {
        unsafe {
            let vfs = Scratch::new();
            let file = vfs.open(true, RW, NO_BUFFERING);
            let event = OwnedHandle(CreateEventW(null_mut(), TRUE, FALSE, null()));
            let port = OwnedHandle(file::CreateIoCompletionPort(file.0, null_mut(), KEY, 1));
            assert!(!event.0.is_null() && !port.0.is_null());

            let mut first = Box::new(Page([0x67; 4096]));
            let mut second = Box::new(Page([0x91; 4096]));
            let mut segments = [0xadu8; 18];
            let list = segments.as_mut_ptr().add(1).cast::<u64>();
            list.write_unaligned(second.0.as_mut_ptr() as u64);
            list.add(1).write_unaligned(first.0.as_mut_ptr() as u64);
            let mut position = [0u8; 9];
            let offset = position.as_mut_ptr().add(1).cast::<i64>();
            offset.write_unaligned(512);
            let mut block = [0x6du8; 18];
            let io = block.as_mut_ptr().add(1);
            let mut cookie = 0xabcd_u32;
            let context = std::ptr::from_mut(&mut cookie).cast::<c_void>();
            let request = Request {
                file: file.0,
                event: event.0,
                apc: null(),
                context,
                io,
                list,
                offset,
            };
            let take = |expected: i32, count: u32, address: HANDLE| {
                let mut bytes = u32::MAX;
                let mut key = 0;
                let mut ptr = null_mut();
                let result =
                    file::GetQueuedCompletionStatus(port.0, &mut bytes, &mut key, &mut ptr, 0);
                assert_eq!(
                    (result, bytes, ptr.cast::<c_void>()),
                    (expected, count, address)
                );
                if address.is_null() {
                    assert_eq!(crate::teb::last_error(), WAIT_TIMEOUT);
                } else {
                    assert_eq!(key, KEY);
                }
            };

            assert_eq!(request.submit(NtWriteFileGather, 8192), STATUS_SUCCESS);
            check_iosb(&block, STATUS_SUCCESS, 8192);
            assert_eq!(WaitForSingleObject(event.0, 0), WAIT_OBJECT_0);
            take(TRUE, 8192, context);
            let disk = std::fs::read(vfs.root.join("pages")).unwrap();
            assert_eq!(&disk[..512], &[0; 512]);
            assert_eq!(&disk[512..4608], &second.0);
            assert_eq!(&disk[4608..], &first.0);

            assert_eq!(file::SetFileCompletionNotificationModes(file.0, 1), TRUE);
            assert_eq!(ResetEvent(event.0), TRUE);
            assert_eq!(request.submit(NtWriteFileGather, 4096), STATUS_SUCCESS);
            check_iosb(&block, STATUS_SUCCESS, 4096);
            assert_eq!(WaitForSingleObject(event.0, 0), WAIT_OBJECT_0);
            take(FALSE, 0, null_mut());

            list.write_unaligned(first.0.as_mut_ptr() as u64);
            list.add(1).write_unaligned(second.0.as_mut_ptr() as u64);
            first.0.fill(0xcc);
            second.0.fill(0xcc);
            assert_eq!(ResetEvent(event.0), TRUE);
            assert_eq!(request.submit(NtReadFileScatter, 4608), PENDING);
            check_iosb(&block, STATUS_SUCCESS, 4608);
            assert_eq!(WaitForSingleObject(event.0, 0), WAIT_OBJECT_0);
            take(TRUE, 4608, context);
            assert!(first.0.iter().all(|&b| b == 0x91));
            assert!(second.0[..512].iter().all(|&b| b == 0x67));
            assert!(second.0[512..].iter().all(|&b| b == 0xcc));

            offset.write_unaligned(8704);
            assert_eq!(request.submit(NtReadFileScatter, 512), PENDING);
            check_iosb(&block, STATUS_END_OF_FILE, 0);
            take(FALSE, 0, context);
            assert_eq!(crate::teb::last_error(), err::ERROR_HANDLE_EOF);
            assert_eq!(ResetEvent(event.0), TRUE);
            let tagged = (event.0 as usize | 1) as HANDLE;
            assert_eq!(
                Request {
                    event: tagged,
                    context: null_mut(),
                    offset: &0,
                    ..request
                }
                .submit(NtReadFileScatter, 512),
                PENDING
            );
            check_iosb(&block, STATUS_SUCCESS, 512);
            assert_eq!(WaitForSingleObject(event.0, 0), WAIT_OBJECT_0);
            take(FALSE, 0, null_mut());
            assert_eq!((segments[0], segments[17]), (0xad, 0xad));
            assert_eq!(cookie, 0xabcd);
            let mut position = [0xffu8; 8];
            assert_eq!(
                nt_query_information_file(file.0, io, position.as_mut_ptr(), 8, 14),
                STATUS_SUCCESS
            );
            assert_eq!(i64::from_le_bytes(position), 0);
        }
    }

    #[test]
    fn rejected_vectors_preserve_file_pages_and_status_block() {
        unsafe extern "win64" fn apc(_: HANDLE, _: *mut u8, _: u32) {}
        unsafe {
            let vfs = Scratch::new();
            let file = vfs.open(true, RW, NO_BUFFERING);
            let event = OwnedHandle(CreateEventW(null_mut(), TRUE, TRUE, null()));
            let mut block = [0x6du8; 18];
            let io = block.as_mut_ptr().add(1);
            let mut page = Box::new(Page([0x43; 4096]));
            let address = page.0.as_mut_ptr() as u64;
            let list = [address, address + 1];
            let list = list.as_ptr();
            let request = Request {
                file: file.0,
                event: event.0,
                apc: null(),
                context: null_mut(),
                io,
                list,
                offset: &0,
            };

            assert_eq!(
                Request {
                    file: null_mut(),
                    ..request
                }
                .submit(NtReadFileScatter, 4096),
                STATUS_INVALID_HANDLE
            );
            assert_eq!(
                Request {
                    event: file.0,
                    ..request
                }
                .submit(NtReadFileScatter, 4096),
                STATUS_OBJECT_TYPE_MISMATCH
            );
            assert_eq!(
                Request {
                    io: null_mut(),
                    ..request
                }
                .submit(NtReadFileScatter, 4096),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(
                Request {
                    offset: std::ptr::dangling(),
                    ..request
                }
                .submit(NtReadFileScatter, 4096),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(
                request.submit(NtWriteFileGather, 512),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                Request {
                    apc: apc as *const c_void,
                    ..request
                }
                .submit(NtWriteFileGather, 4096),
                STATUS_NOT_SUPPORTED
            );
            assert_eq!(WaitForSingleObject(event.0, 0), WAIT_OBJECT_0);

            assert_eq!(
                request.submit(NtReadFileScatter, 513),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(WaitForSingleObject(event.0, 0), WAIT_TIMEOUT);
            assert_eq!(
                Request {
                    list: null(),
                    ..request
                }
                .submit(NtReadFileScatter, 4096),
                STATUS_ACCESS_VIOLATION
            );
            for position in [-2, -1, 1, i64::MAX - 511] {
                assert_eq!(
                    Request {
                        offset: &position,
                        ..request
                    }
                    .submit(NtWriteFileGather, 4096),
                    STATUS_INVALID_PARAMETER
                );
            }
            // The second segment's unaligned page must be caught before
            // the first one reaches disk.
            assert_eq!(SetEvent(event.0), TRUE);
            assert_eq!(
                request.submit(NtWriteFileGather, 8192),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(WaitForSingleObject(event.0, 0), WAIT_TIMEOUT);
            let sync = vfs.open(false, RW, NO_BUFFERING | SYNCHRONOUS);
            assert_eq!(
                Request {
                    file: sync.0,
                    ..request
                }
                .submit(NtReadFileScatter, 4096),
                STATUS_INVALID_PARAMETER
            );
            let readonly = vfs.open(false, 0x8010_0000, NO_BUFFERING);
            assert_eq!(
                Request {
                    file: readonly.0,
                    ..request
                }
                .submit(NtWriteFileGather, 4096),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(block, [0x6d; 18]);
            assert!(page.0.iter().all(|&b| b == 0x43));
            assert_eq!(std::fs::metadata(vfs.root.join("pages")).unwrap().len(), 0);
        }
    }

    #[test]
    fn rtl_callback_reports_dos_errors_and_opaque_context() {
        static RESULT: Mutex<Option<(u32, u32, usize)>> = Mutex::new(None);
        static READY: Condvar = Condvar::new();
        unsafe extern "win64" fn callback(error: u32, bytes: u32, context: HANDLE) {
            *RESULT.lock().unwrap() = Some((error, bytes, context as usize));
            READY.notify_one();
        }
        let next = || {
            let (mut result, _) = READY
                .wait_timeout_while(RESULT.lock().unwrap(), Duration::from_secs(5), |r| {
                    r.is_none()
                })
                .unwrap();
            result.take().expect("I/O callback")
        };
        unsafe {
            let vfs = Scratch::new();
            let file = vfs.open(true, RW, NO_BUFFERING);
            let sync = vfs.open(false, RW, SYNCHRONOUS);
            let event = OwnedHandle(CreateEventW(null_mut(), FALSE, FALSE, null()));
            assert!(!event.0.is_null());
            let saved = crate::teb::last_error();
            crate::teb::set_last_error(0x58db);
            assert_eq!(
                RtlSetIoCompletionCallback(null_mut(), Some(callback), 0),
                STATUS_INVALID_HANDLE
            );
            assert_eq!(
                RtlSetIoCompletionCallback(event.0, Some(callback), 0),
                STATUS_OBJECT_TYPE_MISMATCH
            );
            assert_eq!(
                RtlSetIoCompletionCallback(sync.0, Some(callback), 0),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                RtlSetIoCompletionCallback(file.0, None, 0),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                RtlSetIoCompletionCallback(file.0, Some(callback), 0),
                STATUS_SUCCESS
            );
            assert_eq!(
                RtlSetIoCompletionCallback(file.0, Some(callback), 0),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(crate::teb::last_error(), 0x58db);
            crate::teb::set_last_error(saved);

            let mut page = Box::new(Page([0x9a; 4096]));
            let address = page.0.as_mut_ptr() as u64;
            let mut block = [0x6du8; 18];
            let io = block.as_mut_ptr().add(1);
            // This value is opaque, neither an IOSB nor an OVERLAPPED.
            let context = 0x51a1_d00d_abcd_0001usize as HANDLE;
            let request = Request {
                file: file.0,
                event: null_mut(),
                apc: null(),
                context,
                io,
                list: &address,
                offset: &0,
            };
            assert_eq!(request.submit(NtReadFileScatter, 4096), PENDING);
            assert_eq!(next(), (err::ERROR_HANDLE_EOF, 0, context as usize));
            check_iosb(&block, STATUS_END_OF_FILE, 0);
            assert_eq!(request.submit(NtWriteFileGather, 4096), STATUS_SUCCESS);
            assert_eq!(next(), (0, 4096, context as usize));
            check_iosb(&block, STATUS_SUCCESS, 4096);
        }
    }

    #[test]
    fn native_threadpool_io_delivers_raw_status_and_owns_all_started_callbacks() {
        use crate::kernel32::threadpool::{self as tp, TpIo};
        use crate::ntdll::rtl_tp::{
            TpAllocIoCompletion, TpAllocPool, TpAllocWork, TpCallbackSetEventOnCompletion,
            TpCancelAsyncIoOperation, TpPostWork, TpReleaseIoCompletion, TpReleasePool,
            TpReleaseWork, TpSetPoolMaxThreads, TpStartAsyncIoOperation, TpWaitForIoCompletion,
            TpWaitForWork,
        };

        struct Record {
            instance: usize,
            value: usize,
            block: usize,
            status: NTSTATUS,
            bytes: usize,
            object: usize,
        }
        static OBSERVED: Mutex<Vec<Record>> = Mutex::new(Vec::new());
        unsafe extern "win64" fn record(
            instance: HANDLE,
            done: HANDLE,
            value: HANDLE,
            iosb: *mut u8,
            io: *mut TpIo,
        ) {
            OBSERVED.lock().unwrap().push(Record {
                instance: instance as usize,
                value: value as usize,
                block: iosb as usize,
                status: iosb.cast::<NTSTATUS>().read_unaligned(),
                bytes: iosb.add(8).cast::<usize>().read_unaligned(),
                object: io as usize,
            });
            TpCallbackSetEventOnCompletion(instance, done);
        }
        unsafe extern "win64" fn block(_: HANDLE, context: HANDLE, _: HANDLE) {
            let [started, release] = context.cast::<[HANDLE; 2]>().read_unaligned();
            SetEvent(started);
            WaitForSingleObject(release, 5000);
        }

        unsafe {
            let vfs = Scratch::new();
            let file = vfs.open(true, RW, NO_BUFFERING);
            let sync = vfs.open(false, RW, NO_BUFFERING | SYNCHRONOUS);
            let done = OwnedHandle(CreateEventW(null_mut(), FALSE, FALSE, null()));
            let mut pool = null_mut();
            assert_eq!(TpAllocPool(&mut pool, null_mut()), STATUS_SUCCESS);
            TpSetPoolMaxThreads(pool, 1);
            let mut environment = [0u8; 65];
            let raw = environment.as_mut_ptr().add(1);
            raw.cast::<u32>().write_unaligned(1);
            raw.add(8).cast::<HANDLE>().write_unaligned(pool);
            let env = raw.cast::<c_void>();
            let mut object = [0xadu8; 10];
            let out = object.as_mut_ptr().add(1).cast::<*mut TpIo>();
            let saved = crate::teb::last_error();
            crate::teb::set_last_error(0x5721);
            for (handle, status) in [
                (null_mut(), STATUS_INVALID_HANDLE),
                (done.0, STATUS_OBJECT_TYPE_MISMATCH),
                (sync.0, STATUS_INVALID_PARAMETER),
            ] {
                assert_eq!(
                    TpAllocIoCompletion(out, handle, Some(record), done.0, env),
                    status
                );
            }
            assert_eq!(
                TpAllocIoCompletion(null_mut(), file.0, Some(record), done.0, env),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                TpAllocIoCompletion(out, file.0, None, done.0, env),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(object, [0xad; 10]);
            assert!(!file::handle_has_completion_sink(file.0));
            assert_eq!(
                TpAllocIoCompletion(out, file.0, Some(record), done.0, env),
                STATUS_SUCCESS
            );
            let io = out.read_unaligned();
            assert!(tp::pin_io(io).is_some());
            assert_eq!((object[0], object[9]), (0xad, 0xad));
            assert_eq!(
                TpAllocIoCompletion(out, file.0, Some(record), done.0, env),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(out.read_unaligned(), io);
            assert_eq!(crate::teb::last_error(), 0x5721);
            crate::teb::set_last_error(saved);

            let mut page = Box::new(Page([0xd3; 4096]));
            let address = page.0.as_mut_ptr() as u64;
            let mut iosb = [0x6du8; 18];
            let request = Request {
                file: file.0,
                event: null_mut(),
                apc: null(),
                context: 0x1348_3501_8472_2003usize as HANDLE,
                io: iosb.as_mut_ptr().add(1),
                list: &address,
                offset: &0,
            };
            let expect = |value: HANDLE, status: NTSTATUS, bytes: usize| {
                assert_eq!(WaitForSingleObject(done.0, 5000), WAIT_OBJECT_0);
                TpWaitForIoCompletion(io, FALSE);
                let mut received = OBSERVED.lock().unwrap();
                assert_eq!(received.len(), 1);
                let row = received.pop().unwrap();
                assert_ne!(row.instance, 0);
                assert_ne!(row.block, request.io as usize);
                assert_eq!(row.value, value as usize);
                assert_eq!(
                    (row.status, row.bytes, row.object),
                    (status, bytes, io as usize)
                );
            };

            TpStartAsyncIoOperation(io);
            assert_eq!(
                request.submit(NtWriteFileGather, 512),
                STATUS_INVALID_PARAMETER
            );
            TpCancelAsyncIoOperation(io);
            TpWaitForIoCompletion(io, FALSE);
            assert!(OBSERVED.lock().unwrap().is_empty());

            // Canceling a start that has no notification yet must neither
            // block nor consume the callback for the next started operation.
            TpStartAsyncIoOperation(io);
            TpWaitForIoCompletion(io, TRUE);
            TpStartAsyncIoOperation(io);
            assert_eq!(request.submit(NtReadFileScatter, 4096), PENDING);
            expect(request.context, STATUS_END_OF_FILE, 0);
            check_iosb(&iosb, STATUS_END_OF_FILE, 0);
            TpStartAsyncIoOperation(io);
            assert_eq!(request.submit(NtWriteFileGather, 4096), STATUS_SUCCESS);
            expect(request.context, STATUS_SUCCESS, 4096);
            check_iosb(&iosb, STATUS_SUCCESS, 4096);

            // Win32 overlapped requests also deliver the native packet.
            let mut ov = file::OVERLAPPED {
                internal: 0,
                internal_high: 0,
                offset: 0,
                offset_high: 0,
                h_event: null_mut(),
            };
            page.0.fill(0);
            tp::StartThreadpoolIo(io);
            assert_eq!(
                file::ReadFile(
                    file.0,
                    page.0.as_mut_ptr().cast(),
                    4096,
                    null_mut(),
                    &mut ov
                ),
                TRUE
            );
            expect(std::ptr::from_mut(&mut ov).cast(), STATUS_SUCCESS, 4096);
            assert_eq!(ov.internal_high, 4096);
            assert_eq!(page.0, [0xd3; 4096]);

            // Keep the only worker occupied. TRUE cancels the queued
            // callback but leaves the actual disk read and IOSB intact.
            let started = OwnedHandle(CreateEventW(null_mut(), FALSE, FALSE, null()));
            let release = OwnedHandle(CreateEventW(null_mut(), FALSE, FALSE, null()));
            let mut gate = [started.0, release.0];
            let mut blocker = null_mut();
            assert_eq!(
                TpAllocWork(&mut blocker, Some(block), gate.as_mut_ptr().cast(), env),
                STATUS_SUCCESS
            );
            TpPostWork(blocker);
            assert_eq!(WaitForSingleObject(started.0, 5000), WAIT_OBJECT_0);
            page.0.fill(0);
            TpStartAsyncIoOperation(io);
            assert_eq!(request.submit(NtReadFileScatter, 512), PENDING);
            TpWaitForIoCompletion(io, TRUE);
            SetEvent(release.0);
            TpWaitForWork(blocker, FALSE);
            TpReleaseWork(blocker);
            check_iosb(&iosb, STATUS_SUCCESS, 512);
            assert_eq!(&page.0[..512], &[0xd3; 512]);
            assert_eq!(&page.0[512..], &[0; 3584]);
            assert!(OBSERVED.lock().unwrap().is_empty());

            // The skipped start still owns the file binding after the
            // public reference is retired. A late packet drains it silently.
            TpReleaseIoCompletion(io);
            assert!(tp::pin_io(io).is_none());
            assert!(file::handle_has_completion_sink(file.0));
            assert_eq!(request.submit(NtReadFileScatter, 512), PENDING);
            assert!(!file::handle_has_completion_sink(file.0));
            assert_eq!(WaitForSingleObject(done.0, 0), WAIT_TIMEOUT);
            assert!(OBSERVED.lock().unwrap().is_empty());
            TpReleasePool(pool);
        }
    }

    #[test]
    fn native_volume_geometry_uses_the_pinned_guest_descriptor() {
        use crate::ntdll::{NtQueryVolumeInformationFile as query, STATUS_BUFFER_TOO_SMALL};
        unsafe {
            let scratch = Scratch::new();
            let file = scratch.open(true, RW, SYNCHRONOUS);
            // Keep the handle open while the original directory entry is
            // removed. Resolving the old filename can no longer succeed.
            std::fs::remove_file(scratch.root.join("pages")).unwrap();
            let mut iosb = [0x6du8; 18];
            let mut data = [0x55u8; 98];
            let mut total = 0;
            let mut geometry = [0u8; 8];
            let io = iosb.as_mut_ptr().add(1);
            let out = data.as_mut_ptr().add(1);
            for (class, size) in [(3, 24usize), (7, 32), (14, 96)] {
                data.fill(0x55);
                assert_eq!(
                    query(file.0, io, out, size as u32 - 1, class),
                    STATUS_BUFFER_TOO_SMALL
                );
                check_iosb(&iosb, STATUS_BUFFER_TOO_SMALL, 0);
                assert_eq!(data, [0x55; 98]);
                assert_eq!(query(file.0, io, out, 96, class), STATUS_SUCCESS);
                check_iosb(&iosb, STATUS_SUCCESS, size);
                assert_eq!(data[0], 0x55);
                assert!(data[1 + size..].iter().all(|b| *b == 0x55));
                let units = |i: usize| out.add(8 * i).cast::<u64>().read_unaligned();
                if class == 3 {
                    total = units(0);
                    assert_ne!(total, 0);
                    geometry.copy_from_slice(&data[size - 7..=size]);
                    assert_ne!(u32::from_le_bytes(geometry[..4].try_into().unwrap()), 0);
                    assert_ne!(u32::from_le_bytes(geometry[4..].try_into().unwrap()), 0);
                }
                assert_eq!(units(0), total);
                assert!(units(1) <= total);
                assert_eq!(&data[size - 7..=size], geometry);
                if class == 7 {
                    assert!(units(1) <= units(2));
                }
                if class == 14 {
                    assert_eq!(units(1) + units(6), units(0));
                    assert_eq!(units(4) + units(6), units(3));
                    assert_eq!(
                        [units(2), units(5), units(7), units(8), units(9), units(10)],
                        [0; 6]
                    );
                }
            }
            #[cfg(target_vendor = "apple")]
            {
                assert_eq!(query(file.0, io, out, 8, 4), STATUS_SUCCESS);
                check_iosb(&iosb, STATUS_SUCCESS, 8);
                assert_ne!(out.add(4).cast::<u32>().read_unaligned() & 0x20, 0);
            }
            assert_eq!(query(file.0, io, out, 96, 1), STATUS_NOT_SUPPORTED);
            check_iosb(&iosb, STATUS_NOT_SUPPORTED, 0);
            assert_eq!(query(file.0, io, out, 96, 0), STATUS_INVALID_PARAMETER);
            check_iosb(&iosb, STATUS_INVALID_PARAMETER, 0);
            assert_eq!(
                query(file.0, io, 1usize as *mut u8, 96, 3),
                STATUS_ACCESS_VIOLATION
            );
            check_iosb(&iosb, STATUS_ACCESS_VIOLATION, 0);
            assert_eq!(
                query(file.0, null_mut(), out, 96, 3),
                STATUS_ACCESS_VIOLATION
            );
            iosb.fill(0x6d);
            assert_eq!(query(null_mut(), io, out, 96, 3), STATUS_INVALID_HANDLE);
            check_iosb(&iosb, STATUS_INVALID_HANDLE, 0x6d6d_6d6d_6d6d_6d6d);
        }
    }

    #[test]
    fn native_flushes_pin_regular_guest_files_and_preserve_rejected_iosbs() {
        unsafe {
            let temp = Scratch::new();
            let writer = temp.open(true, RW, SYNCHRONOUS);
            let reader = temp.open(false, 0x8010_0000, SYNCHRONOUS);
            let mut n = 0u32;
            let data = b"nt-file-flush";
            assert_eq!(
                file::WriteFile(
                    writer.0,
                    data.as_ptr().cast(),
                    data.len() as u32,
                    &mut n,
                    null_mut()
                ),
                TRUE
            );
            assert_eq!(n as usize, data.len());
            let mut raw = [0x6du8; 18];
            let io = raw.as_mut_ptr().add(1);
            let event = OwnedHandle(CreateEventW(null_mut(), TRUE, FALSE, null()));
            let last = crate::teb::last_error();
            assert_eq!(NtFlushBuffersFile(null_mut(), io), STATUS_INVALID_HANDLE);
            assert_eq!(NtFlushBuffersFile(event.0, io), STATUS_OBJECT_TYPE_MISMATCH);
            assert_eq!(NtFlushBuffersFile(reader.0, io), STATUS_ACCESS_DENIED);
            assert_eq!(
                NtFlushBuffersFile(writer.0, null_mut()),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(
                NtFlushBuffersFile(writer.0, 1usize as _),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(
                NtFlushBuffersFileEx(writer.0, 2, null(), 0, io),
                STATUS_NOT_SUPPORTED
            );
            assert_eq!(
                NtFlushBuffersFileEx(writer.0, 0, null(), 1, io),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtFlushBuffersFileEx(writer.0, 0, io.cast(), 0, io),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(raw, [0x6d; 18]);
            assert_eq!(NtFlushBuffersFile(writer.0, io), 0);
            check_iosb(&raw, 0, 0);
            raw.fill(0x6d);
            assert_eq!(NtFlushBuffersFileEx(writer.0, 4, null(), 0, io), 0);
            check_iosb(&raw, 0, 0);
            assert_eq!(crate::teb::last_error(), last);
            assert_eq!(std::fs::read(temp.root.join("pages")).unwrap(), data);
            drop(writer);
            let append = temp.open(false, 0x0010_0004, SYNCHRONOUS);
            raw.fill(0x6d);
            assert_eq!(NtFlushBuffersFile(append.0, io), 0);
            check_iosb(&raw, 0, 0);
        }
    }
}
