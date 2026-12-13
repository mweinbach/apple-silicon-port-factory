//! Native I/O cancellation and directory change notifications.
//!
//! ABI, status codes, IOSB matching, event/handle signaling, and APC/IOCP
//! completion semantics adapted from Wine 12.0-rc2 dlls/ntdll/unix/file.c,
//! server/async.c, server/change.c, dlls/ntdll/tests/{pipe,change}.c, and
//! include/winternl.h.
//! Copyright 1993 Erik Bos, 1996-2004 Alexandre Julliard, 2003 Eric Pouech,
//! 2006 Mike McCormack and Wine contributors.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{
    registry::{writable, write},
    STATUS_ACCESS_VIOLATION, STATUS_INVALID_HANDLE, STATUS_INVALID_PARAMETER,
    STATUS_NOT_SUPPORTED, STATUS_OBJECT_TYPE_MISMATCH, STATUS_SUCCESS,
};
use crate::{
    handles::{self, Event},
    kernel32::{file, memory, threads},
    types::{HANDLE, NTSTATUS},
};
use std::{
    ffi::c_void,
    sync::{atomic::Ordering, Arc},
};

const STATUS_NOT_FOUND: NTSTATUS = 0xC000_0225u32 as NTSTATUS;

// Wine 12 dlls/ntdll/unix/file.c FILE_NOTIFY_ALL (bits 0..=6 and bit 8).
const FILE_NOTIFY_ALL: u32 = 0x0000_017F;

unsafe fn write_iosb(iosb: *mut u8, status: NTSTATUS, information: usize) -> NTSTATUS {
    if let Err(e) = write(iosb.add(8), &information.to_le_bytes()) {
        return e;
    }
    if let Err(e) = write(iosb, &status.to_le_bytes()) {
        return e;
    }
    status
}

unsafe fn cancel_file_io(
    handle: HANDLE,
    io: *const c_void,
    io_status: *mut u8,
    current_thread_only: bool,
) -> NTSTATUS {
    if let Err(e) = writable(io_status, 16) {
        return e;
    }
    let iosb_tag = (!io.is_null()).then_some(io as usize);
    let status = file::cancel_io_file(handle, iosb_tag, current_thread_only);
    if status == STATUS_INVALID_HANDLE || status == STATUS_OBJECT_TYPE_MISMATCH {
        return status;
    }
    write_iosb(io_status, status, 0)
}

pub unsafe extern "win64" fn NtCancelIoFile(
    handle: HANDLE,
    io_status: *mut u8,
) -> NTSTATUS {
    cancel_file_io(handle, std::ptr::null(), io_status, true)
}

pub unsafe extern "win64" fn NtCancelIoFileEx(
    handle: HANDLE,
    io: *const c_void,
    io_status: *mut u8,
) -> NTSTATUS {
    cancel_file_io(handle, io, io_status, false)
}

pub unsafe extern "win64" fn NtCancelSynchronousIoFile(
    thread: HANDLE,
    io: *const c_void,
    io_status: *mut u8,
) -> NTSTATUS {
    if let Err(e) = writable(io_status, 16) {
        return e;
    }
    let Some(target) = threads::thread_obj(thread) else {
        return if thread == handles::CURRENT_PROCESS || handles::get(thread).is_some() {
            STATUS_OBJECT_TYPE_MISMATCH
        } else {
            STATUS_INVALID_HANDLE
        };
    };
    let tid = target.tid.load(Ordering::Acquire) as u32;
    // `io` is an optional IOSB address tag; never dereference it.
    let iosb_tag = (!io.is_null()).then_some(io as usize);
    let status = if file::cancel_sync_io(tid, iosb_tag) {
        STATUS_SUCCESS
    } else {
        STATUS_NOT_FOUND
    };
    write_iosb(io_status, status, 0)
}

fn resolve_optional_event(event: HANDLE) -> Result<Option<Arc<Event>>, NTSTATUS> {
    if event.is_null() {
        return Ok(None);
    }
    if let Some(ev) = handles::get_as::<Event>(event) {
        Ok(Some(ev))
    } else if event == handles::CURRENT_PROCESS
        || event == handles::CURRENT_THREAD
        || handles::get(event).is_some()
    {
        Err(STATUS_OBJECT_TYPE_MISMATCH)
    } else {
        Err(STATUS_INVALID_HANDLE)
    }
}

pub unsafe extern "win64" fn NtNotifyChangeDirectoryFile(
    handle: HANDLE,
    event: HANDLE,
    apc_routine: *const c_void,
    apc_context: *mut c_void,
    io_status_block: *mut u8,
    buffer: *mut c_void,
    buffer_size: u32,
    completion_filter: u32,
    watch_tree: u8,
) -> NTSTATUS {
    if let Err(e) = writable(io_status_block, 16) {
        return e;
    }
    if completion_filter == 0 || (completion_filter & !FILE_NOTIFY_ALL) != 0 {
        return STATUS_INVALID_PARAMETER;
    }
    if buffer_size != 0 && writable(buffer.cast(), buffer_size as usize).is_err() {
        return STATUS_ACCESS_VIOLATION;
    }
    if !apc_routine.is_null() {
        if !crate::has_guest_dispatcher() {
            return STATUS_NOT_SUPPORTED;
        }
        if crate::is_unregistered_host_text(apc_routine as usize)
            || memory::inaccessible(apc_routine as usize, 1, false).is_some()
        {
            return STATUS_INVALID_PARAMETER;
        }
    }
    let explicit_event = match resolve_optional_event(event) {
        Ok(ev) => ev,
        Err(status) => return status,
    };
    file::notify_change_directory(
        handle,
        explicit_event,
        apc_routine,
        apc_context,
        io_status_block,
        buffer,
        buffer_size,
        completion_filter,
        watch_tree != 0,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        kernel32::{
            file::{
                CreateDirectoryW, CreateFileW, CreateIoCompletionPort, CreateMailslotW,
                CreateNamedPipeW, CreatePipe, GetOverlappedResult, GetQueuedCompletionStatus,
                LockFileEx, ReadFile, RemoveDirectoryW, UnlockFileEx, INVALID_HANDLE_VALUE,
                OVERLAPPED,
            },
            process::GetCurrentProcess,
            threads::{CloseHandle, CreateEventW, GetCurrentThread, WaitForSingleObject},
        },
        strings::to_wide_z,
        teb,
        types::{err, FALSE, TRUE},
    };
    use std::{
        ptr::{null, null_mut},
        sync::mpsc,
        time::{Duration, Instant},
    };

    const STATUS_PENDING: NTSTATUS = 0x0000_0103;
    const STATUS_NOTIFY_ENUM_DIR: NTSTATUS = 0x0000_010C;
    const STATUS_CANCELLED: NTSTATUS = 0xC000_0120u32 as NTSTATUS;
    const WAIT_OBJECT_0: u32 = 0;
    const WAIT_TIMEOUT: u32 = 0x102;
    const GENERIC_READ: u32 = 0x8000_0000;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const FILE_SHARE_ALL: u32 = 0x7;
    const CREATE_ALWAYS: u32 = 2;
    const OPEN_EXISTING: u32 = 3;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const FILE_FLAG_OVERLAPPED: u32 = 0x4000_0000;
    const LOCKFILE_EXCLUSIVE_LOCK: u32 = 0x2;
    const ERROR_OPERATION_ABORTED: u32 = 995;
    const FILE_ACTION_ADDED: u32 = 1;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct IoStatusBlock {
        status: NTSTATUS,
        pad: u32,
        information: usize,
    }

    fn iosb_sentinel() -> IoStatusBlock {
        IoStatusBlock {
            status: 0x0123_4567,
            pad: 0x89ab_cdef,
            information: 0x1234_5678,
        }
    }

    fn make_temp_win_dir(tag: &str) -> (String, std::path::PathBuf, crate::path::tests::ScopedMountGuard) {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let name = format!("nt_io_cancel_{tag}_{}_{nanos}", std::process::id());
        let win = format!(r"Q:\{name}");
        let host = std::env::temp_dir().join(&name);
        std::fs::create_dir(&host).unwrap();
        let mount = crate::path::tests::scoped_mount_for_test(&win, &host);
        (win, host, mount)
    }

    #[test]
    fn cancel_io_validation_and_pipe_matching() {
        unsafe {
            let mut sb = iosb_sentinel();
            let ev = CreateEventW(null_mut(), TRUE, FALSE, null());
            assert!(!ev.is_null());

            // Unwritable / NULL IO_STATUS_BLOCK -> STATUS_ACCESS_VIOLATION.
            assert_eq!(NtCancelIoFile(ev, null_mut()), STATUS_ACCESS_VIOLATION);
            assert_eq!(
                NtCancelIoFileEx(ev, null(), 0xdead_beefusize as *mut u8),
                STATUS_ACCESS_VIOLATION
            );
            // Invalid and non-file handles do not touch IO_STATUS_BLOCK.
            assert_eq!(
                NtCancelIoFile(0xdead_beefusize as HANDLE, (&mut sb as *mut IoStatusBlock).cast()),
                STATUS_INVALID_HANDLE
            );
            assert_eq!((sb.status, sb.pad, sb.information), (0x0123_4567, 0x89ab_cdef, 0x1234_5678));
            assert_eq!(
                NtCancelIoFileEx(ev, null(), (&mut sb as *mut IoStatusBlock).cast()),
                STATUS_OBJECT_TYPE_MISMATCH
            );
            assert_eq!(
                NtCancelIoFile(GetCurrentThread(), (&mut sb as *mut IoStatusBlock).cast()),
                STATUS_OBJECT_TYPE_MISMATCH
            );
            assert_eq!((sb.status, sb.pad, sb.information), (0x0123_4567, 0x89ab_cdef, 0x1234_5678));

            // Real pipe with two overlapped reads: selective NtCancelIoFileEx, then cross-thread Ex, then empty CancelIo vs Ex.
            let mut rd = null_mut();
            let mut wr = null_mut();
            assert_eq!(CreatePipe(&mut rd, &mut wr, null_mut(), 0), TRUE);

            // Empty pipe: NtCancelIoFile succeeds; NtCancelIoFileEx returns STATUS_NOT_FOUND.
            teb::set_last_error(0x1337);
            assert_eq!(
                NtCancelIoFile(rd, (&mut sb as *mut IoStatusBlock).cast()),
                STATUS_SUCCESS
            );
            assert_eq!((sb.status, sb.pad, sb.information), (STATUS_SUCCESS, 0x89ab_cdef, 0));
            assert_eq!(teb::last_error(), 0x1337);

            sb = iosb_sentinel();
            assert_eq!(
                NtCancelIoFileEx(rd, null(), (&mut sb as *mut IoStatusBlock).cast()),
                STATUS_NOT_FOUND
            );
            assert_eq!((sb.status, sb.pad, sb.information), (STATUS_NOT_FOUND, 0x89ab_cdef, 0));

            let mut buf1 = [0u8; 8];
            let mut buf2 = [0u8; 8];
            let mut ov1: OVERLAPPED = std::mem::zeroed();
            let mut ov2: OVERLAPPED = std::mem::zeroed();
            ov1.h_event = ev;
            assert_eq!(ReadFile(rd, buf1.as_mut_ptr().cast(), 8, null_mut(), &mut ov1), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_IO_PENDING);
            assert_eq!(ReadFile(rd, buf2.as_mut_ptr().cast(), 8, null_mut(), &mut ov2), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_IO_PENDING);

            // Unaligned output IO_STATUS_BLOCK: cancel only ov1.
            let mut unaligned = [0xAAu8; 20];
            let iosb_ptr = unaligned.as_mut_ptr().add(1);
            assert_eq!(
                NtCancelIoFileEx(rd, (&ov1 as *const OVERLAPPED).cast(), iosb_ptr),
                STATUS_SUCCESS
            );
            assert_eq!(unaligned[0], 0xAA);
            assert_eq!(unaligned[17], 0xAA);
            assert_eq!(iosb_ptr.cast::<NTSTATUS>().read_unaligned(), STATUS_SUCCESS);
            assert_eq!(iosb_ptr.add(8).cast::<usize>().read_unaligned(), 0);
            assert_eq!(WaitForSingleObject(ev, 1000), WAIT_OBJECT_0);
            let mut got = 99u32;
            assert_eq!(GetOverlappedResult(rd, &mut ov1, &mut got, FALSE), FALSE);
            assert_eq!((teb::last_error(), got), (ERROR_OPERATION_ABORTED, 0));
            assert_eq!(file::load_ov_internal(&mut ov2), file::STATUS_PENDING);

            // Cancel ov2 from another thread using NtCancelIoFileEx.
            let rd_addr = rd as usize;
            let ov2_addr = &ov2 as *const OVERLAPPED as usize;
            let helper = std::thread::spawn(move || {
                let mut cancel_sb = iosb_sentinel();
                let st = NtCancelIoFileEx(
                    rd_addr as HANDLE,
                    ov2_addr as *const c_void,
                    (&mut cancel_sb as *mut IoStatusBlock).cast(),
                );
                (st, cancel_sb.status, cancel_sb.information)
            });
            assert_eq!(helper.join().unwrap(), (STATUS_SUCCESS, STATUS_SUCCESS, 0));
            assert_eq!(file::load_ov_internal(&mut ov2), file::STATUS_CANCELLED);

            assert_eq!(CloseHandle(rd), TRUE);
            assert_eq!(CloseHandle(wr), TRUE);
            assert_eq!(CloseHandle(ev), TRUE);
        }
    }

    #[test]
    fn notify_change_directory_validation_events_enum_dir_and_cancel() {
        unsafe {
            let (win_dir, host_dir, _mount) = make_temp_win_dir("dir");
            let w_dir = to_wide_z(&win_dir);
            let hdir = CreateFileW(
                w_dir.as_ptr(),
                GENERIC_READ | 0x0010_0000, // SYNCHRONIZE
                FILE_SHARE_ALL,
                null_mut(),
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OVERLAPPED,
                null_mut(),
            );
            assert_ne!(hdir, INVALID_HANDLE_VALUE);
            let ev = CreateEventW(null_mut(), FALSE, FALSE, null());
            assert!(!ev.is_null());

            // Validation checks (matching Wine tests/change.c).
            assert_eq!(
                NtNotifyChangeDirectoryFile(
                    null_mut(),
                    null_mut(),
                    null(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    0,
                    0,
                    0
                ),
                STATUS_ACCESS_VIOLATION
            );
            let mut sb = iosb_sentinel();
            assert_eq!(
                NtNotifyChangeDirectoryFile(
                    hdir,
                    ev,
                    null(),
                    null_mut(),
                    (&mut sb as *mut IoStatusBlock).cast(),
                    null_mut(),
                    0,
                    0,
                    0
                ),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtNotifyChangeDirectoryFile(
                    hdir,
                    ev,
                    null(),
                    null_mut(),
                    (&mut sb as *mut IoStatusBlock).cast(),
                    null_mut(),
                    0,
                    u32::MAX,
                    0
                ),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtNotifyChangeDirectoryFile(
                    hdir,
                    ev,
                    null(),
                    null_mut(),
                    (&mut sb as *mut IoStatusBlock).cast(),
                    null_mut(),
                    16,
                    FILE_NOTIFY_ALL,
                    0
                ),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(
                NtNotifyChangeDirectoryFile(
                    ev,
                    null_mut(),
                    null(),
                    null_mut(),
                    (&mut sb as *mut IoStatusBlock).cast(),
                    null_mut(),
                    0,
                    FILE_NOTIFY_ALL,
                    0
                ),
                STATUS_OBJECT_TYPE_MISMATCH
            );
            assert_eq!(
                NtNotifyChangeDirectoryFile(
                    hdir,
                    hdir,
                    null(),
                    null_mut(),
                    (&mut sb as *mut IoStatusBlock).cast(),
                    null_mut(),
                    0,
                    FILE_NOTIFY_ALL,
                    0
                ),
                STATUS_OBJECT_TYPE_MISMATCH
            );
            // IOSB untouched on every failed validation.
            assert_eq!((sb.status, sb.pad, sb.information), (0x0123_4567, 0x89ab_cdef, 0x1234_5678));

            // 1. Explicit event: STATUS_PENDING leaves IOSB untouched; change signals ev ONLY (not hdir).
            let mut buf = [0u8; 4096];
            let sub_win = format!(r"{win_dir}\hoo");
            let w_sub = to_wide_z(&sub_win);
            assert_eq!(
                NtNotifyChangeDirectoryFile(
                    hdir,
                    ev,
                    null(),
                    null_mut(),
                    (&mut sb as *mut IoStatusBlock).cast(),
                    buf.as_mut_ptr().cast(),
                    buf.len() as u32,
                    FILE_NOTIFY_ALL,
                    0
                ),
                STATUS_PENDING
            );
            assert_eq!((sb.status, sb.information), (0x0123_4567, 0x1234_5678));
            assert_eq!(WaitForSingleObject(ev, 50), WAIT_TIMEOUT);
            assert_eq!(WaitForSingleObject(hdir, 50), WAIT_TIMEOUT);

            assert_eq!(CreateDirectoryW(w_sub.as_ptr(), null_mut()), TRUE);
            assert_eq!(WaitForSingleObject(ev, 3000), WAIT_OBJECT_0);
            assert_eq!(WaitForSingleObject(hdir, 50), WAIT_TIMEOUT);
            assert_eq!((sb.status, sb.pad, sb.information), (STATUS_SUCCESS, 0x89ab_cdef, 0x12));
            let next_off = u32::from_le_bytes(buf[0..4].try_into().unwrap());
            let action = u32::from_le_bytes(buf[4..8].try_into().unwrap());
            let name_len = u32::from_le_bytes(buf[8..12].try_into().unwrap());
            assert_eq!((next_off, action, name_len), (0, FILE_ACTION_ADDED, 6));
            let name_u16: Vec<u16> = buf[12..18]
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect();
            assert_eq!(String::from_utf16(&name_u16).unwrap(), "hoo");

            // 2. NULL event + NULL/0 buffer -> signals hdir (manual-reset) with STATUS_NOTIFY_ENUM_DIR.
            sb = iosb_sentinel();
            assert_eq!(
                NtNotifyChangeDirectoryFile(
                    hdir,
                    null_mut(),
                    null(),
                    null_mut(),
                    (&mut sb as *mut IoStatusBlock).cast(),
                    null_mut(),
                    0,
                    FILE_NOTIFY_ALL,
                    0
                ),
                STATUS_PENDING
            );
            assert_eq!(WaitForSingleObject(hdir, 0), WAIT_TIMEOUT);
            assert_eq!(RemoveDirectoryW(w_sub.as_ptr()), TRUE);
            assert_eq!(WaitForSingleObject(hdir, 3000), WAIT_OBJECT_0);
            assert_eq!(WaitForSingleObject(hdir, 0), WAIT_OBJECT_0);
            assert_eq!((sb.status, sb.information), (STATUS_NOTIFY_ENUM_DIR, 0));

            // 3. Multiple pending watches: cancel one by IOSB via NtCancelIoFileEx, then the rest via NtCancelIoFile.
            let mut sb1 = iosb_sentinel();
            let mut sb2 = iosb_sentinel();
            let mut cancel_sb = iosb_sentinel();
            assert_eq!(
                NtNotifyChangeDirectoryFile(
                    hdir,
                    null_mut(),
                    null(),
                    null_mut(),
                    (&mut sb1 as *mut IoStatusBlock).cast(),
                    buf.as_mut_ptr().cast(),
                    buf.len() as u32,
                    FILE_NOTIFY_ALL,
                    0
                ),
                STATUS_PENDING
            );
            assert_eq!(
                NtNotifyChangeDirectoryFile(
                    hdir,
                    null_mut(),
                    null(),
                    null_mut(),
                    (&mut sb2 as *mut IoStatusBlock).cast(),
                    buf.as_mut_ptr().cast(),
                    buf.len() as u32,
                    FILE_NOTIFY_ALL,
                    0
                ),
                STATUS_PENDING
            );
            assert_eq!(
                NtCancelIoFileEx(
                    hdir,
                    (&sb1 as *const IoStatusBlock).cast(),
                    (&mut cancel_sb as *mut IoStatusBlock).cast()
                ),
                STATUS_SUCCESS
            );
            assert_eq!((cancel_sb.status, cancel_sb.information), (STATUS_SUCCESS, 0));
            assert_eq!((sb1.status, sb1.information), (STATUS_CANCELLED, 0));
            assert_eq!((sb2.status, sb2.information), (0x0123_4567, 0x1234_5678));

            cancel_sb = iosb_sentinel();
            assert_eq!(
                NtCancelIoFile(hdir, (&mut cancel_sb as *mut IoStatusBlock).cast()),
                STATUS_SUCCESS
            );
            assert_eq!((cancel_sb.status, cancel_sb.information), (STATUS_SUCCESS, 0));
            assert_eq!((sb2.status, sb2.information), (STATUS_CANCELLED, 0));

            // 4. IOCP binding + apc_context completion delivery.
            let iocp = CreateIoCompletionPort(hdir, null_mut(), 0xCAFE_1234, 1);
            assert!(!iocp.is_null());
            sb = iosb_sentinel();
            let ctx_val = 0x55AA_0011usize as *mut c_void;
            assert_eq!(
                NtNotifyChangeDirectoryFile(
                    hdir,
                    null_mut(),
                    null(),
                    ctx_val,
                    (&mut sb as *mut IoStatusBlock).cast(),
                    buf.as_mut_ptr().cast(),
                    buf.len() as u32,
                    FILE_NOTIFY_ALL,
                    0
                ),
                STATUS_PENDING
            );
            assert_eq!(CreateDirectoryW(w_sub.as_ptr(), null_mut()), TRUE);
            let (mut bytes, mut key, mut ov_out) = (0u32, 0usize, null_mut());
            assert_eq!(
                GetQueuedCompletionStatus(iocp, &mut bytes, &mut key, &mut ov_out, 3000),
                TRUE
            );
            assert_eq!((key, ov_out as usize, bytes), (0xCAFE_1234, ctx_val as usize, 0x12));
            assert_eq!((sb.status, sb.information), (STATUS_SUCCESS, 0x12));
            let _ = RemoveDirectoryW(w_sub.as_ptr());

            assert_eq!(CloseHandle(iocp), TRUE);
            assert_eq!(CloseHandle(hdir), TRUE);
            assert_eq!(CloseHandle(ev), TRUE);
            // Closed directory handle -> STATUS_INVALID_HANDLE without touching IOSB.
            cancel_sb = iosb_sentinel();
            assert_eq!(
                NtCancelIoFile(hdir, (&mut cancel_sb as *mut IoStatusBlock).cast()),
                STATUS_INVALID_HANDLE
            );
            assert_eq!(
                (cancel_sb.status, cancel_sb.information),
                (0x0123_4567, 0x1234_5678)
            );
            let _ = std::fs::remove_dir_all(&host_dir);
        }
    }

    #[test]
    fn cancel_synchronous_io_validation_lock_mailslot_and_message_pipe() {
        unsafe {
            let mut sb = iosb_sentinel();
            // Validation (matching Wine tests/pipe.c test_cancelsynchronousio).
            assert_eq!(
                NtCancelSynchronousIoFile(
                    0xdead_beefusize as HANDLE,
                    null(),
                    (&mut sb as *mut IoStatusBlock).cast()
                ),
                STATUS_INVALID_HANDLE
            );
            assert_eq!((sb.status, sb.information), (0x0123_4567, 0x1234_5678));
            assert_eq!(
                NtCancelSynchronousIoFile(
                    GetCurrentProcess(),
                    null(),
                    (&mut sb as *mut IoStatusBlock).cast()
                ),
                STATUS_OBJECT_TYPE_MISMATCH
            );
            assert_eq!(
                NtCancelSynchronousIoFile(GetCurrentThread(), null(), null_mut()),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(
                NtCancelSynchronousIoFile(
                    GetCurrentThread(),
                    null(),
                    0xdead_beefusize as *mut u8
                ),
                STATUS_ACCESS_VIOLATION
            );
            // Bogus `io` pointer tag is NOT dereferenced.
            assert_eq!(
                NtCancelSynchronousIoFile(
                    GetCurrentThread(),
                    0xdead_beefusize as *const c_void,
                    (&mut sb as *mut IoStatusBlock).cast()
                ),
                STATUS_NOT_FOUND
            );
            assert_eq!((sb.status, sb.pad, sb.information), (STATUS_NOT_FOUND, 0x89ab_cdef, 0));

            // Async I/O on current thread must NOT be cancelled by NtCancelSynchronousIoFile.
            let mut rd = null_mut();
            let mut wr = null_mut();
            assert_eq!(CreatePipe(&mut rd, &mut wr, null_mut(), 0), TRUE);
            let mut ov: OVERLAPPED = std::mem::zeroed();
            let mut pbuf = [0u8; 4];
            assert_eq!(ReadFile(rd, pbuf.as_mut_ptr().cast(), 4, null_mut(), &mut ov), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_IO_PENDING);
            sb = iosb_sentinel();
            assert_eq!(
                NtCancelSynchronousIoFile(
                    GetCurrentThread(),
                    null(),
                    (&mut sb as *mut IoStatusBlock).cast()
                ),
                STATUS_NOT_FOUND
            );
            assert_eq!(file::load_ov_internal(&mut ov), file::STATUS_PENDING);
            assert_eq!(
                NtCancelIoFile(rd, (&mut sb as *mut IoStatusBlock).cast()),
                STATUS_SUCCESS
            );
            assert_eq!(CloseHandle(rd), TRUE);
            assert_eq!(CloseHandle(wr), TRUE);

            // 1. Blocking LockFileEx on worker thread with OVERLAPPED/IOSB matching.
            let (win_dir, host_dir, _mount) = make_temp_win_dir("sync_lock");
            let file_win = to_wide_z(&format!(r"{win_dir}\lock.bin"));
            let h1 = CreateFileW(
                file_win.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_ALL,
                null_mut(),
                CREATE_ALWAYS,
                0,
                null_mut(),
            );
            let h2 = CreateFileW(
                file_win.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_ALL,
                null_mut(),
                OPEN_EXISTING,
                0,
                null_mut(),
            );
            assert_ne!(h1, INVALID_HANDLE_VALUE);
            assert_ne!(h2, INVALID_HANDLE_VALUE);
            let mut ov_hold: OVERLAPPED = std::mem::zeroed();
            assert_eq!(LockFileEx(h1, LOCKFILE_EXCLUSIVE_LOCK, 0, 16, 0, &mut ov_hold), TRUE);

            let (tx, rx) = mpsc::channel();
            let h2_addr = h2 as usize;
            let lock_worker = std::thread::spawn(move || {
                let tid = teb::thread_id();
                let h_thr = handles::insert(crate::thread::ensure_current_thread_object());
                let mut wait_ov: OVERLAPPED = std::mem::zeroed();
                let ov_addr = &wait_ov as *const OVERLAPPED as usize;
                tx.send((tid, h_thr as usize, ov_addr)).unwrap();
                let ok = LockFileEx(
                    h2_addr as HANDLE,
                    LOCKFILE_EXCLUSIVE_LOCK,
                    0,
                    16,
                    0,
                    &mut wait_ov,
                );
                (ok, teb::last_error())
            });
            let (wtid, h_thr_addr, ov_addr) = rx.recv().unwrap();
            let deadline = Instant::now() + Duration::from_secs(3);
            while !file::thread_io_pending(wtid) && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(1));
            }
            assert!(file::thread_io_pending(wtid));
            // Mismatched IOSB tag must return STATUS_NOT_FOUND and leave worker blocked.
            sb = iosb_sentinel();
            assert_eq!(
                NtCancelSynchronousIoFile(
                    h_thr_addr as HANDLE,
                    (&sb as *const IoStatusBlock).cast(),
                    (&mut sb as *mut IoStatusBlock).cast()
                ),
                STATUS_NOT_FOUND
            );
            // Matching IOSB tag cancels the blocking LockFileEx.
            sb = iosb_sentinel();
            assert_eq!(
                NtCancelSynchronousIoFile(
                    h_thr_addr as HANDLE,
                    ov_addr as *const c_void,
                    (&mut sb as *mut IoStatusBlock).cast()
                ),
                STATUS_SUCCESS
            );
            assert_eq!((sb.status, sb.information), (STATUS_SUCCESS, 0));
            assert_eq!(lock_worker.join().unwrap(), (FALSE, ERROR_OPERATION_ABORTED));
            assert_eq!(CloseHandle(h_thr_addr as HANDLE), TRUE);
            assert_eq!(UnlockFileEx(h1, 0, 16, 0, &mut ov_hold), TRUE);
            assert_eq!(CloseHandle(h2), TRUE);
            assert_eq!(CloseHandle(h1), TRUE);
            let _ = std::fs::remove_dir_all(&host_dir);

            // 2. Blocking mailslot ReadFile cancelled via NtCancelSynchronousIoFile(thread, NULL, &sb).
            let slot_name = to_wide_z(&format!(
                r"\\.\mailslot\nt_sync_cancel_{}",
                std::process::id()
            ));
            let slot = CreateMailslotW(slot_name.as_ptr(), 0, u32::MAX, null_mut());
            assert_ne!(slot, INVALID_HANDLE_VALUE);
            let (tx2, rx2) = mpsc::channel();
            let slot_addr = slot as usize;
            let slot_worker = std::thread::spawn(move || {
                let tid = teb::thread_id();
                let h_thr = handles::insert(crate::thread::ensure_current_thread_object());
                tx2.send((tid, h_thr as usize)).unwrap();
                let mut buf = [0u8; 32];
                let mut got = 0u32;
                let ok = ReadFile(
                    slot_addr as HANDLE,
                    buf.as_mut_ptr().cast(),
                    buf.len() as u32,
                    &mut got,
                    null_mut(),
                );
                (ok, teb::last_error(), got)
            });
            let (stid, sthr_addr) = rx2.recv().unwrap();
            let deadline = Instant::now() + Duration::from_secs(3);
            while !file::thread_io_pending(stid) && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(1));
            }
            assert!(file::thread_io_pending(stid));
            sb = iosb_sentinel();
            assert_eq!(
                NtCancelSynchronousIoFile(
                    sthr_addr as HANDLE,
                    null(),
                    (&mut sb as *mut IoStatusBlock).cast()
                ),
                STATUS_SUCCESS
            );
            assert_eq!((sb.status, sb.information), (STATUS_SUCCESS, 0));
            assert_eq!(slot_worker.join().unwrap(), (FALSE, ERROR_OPERATION_ABORTED, 0));
            assert_eq!(CloseHandle(sthr_addr as HANDLE), TRUE);
            assert_eq!(CloseHandle(slot), TRUE);

            // 3. Blocking message-mode named pipe ReadFile cancelled via NtCancelSynchronousIoFile.
            let pipe_name = to_wide_z(&format!(
                r"\\.\pipe\nt_sync_msg_cancel_{}",
                std::process::id()
            ));
            const PIPE_ACCESS_DUPLEX: u32 = 3;
            const PIPE_TYPE_MESSAGE: u32 = 4;
            const PIPE_READMODE_MESSAGE: u32 = 2;
            let srv = CreateNamedPipeW(
                pipe_name.as_ptr(),
                PIPE_ACCESS_DUPLEX,
                PIPE_TYPE_MESSAGE | PIPE_READMODE_MESSAGE,
                1,
                4096,
                4096,
                0,
                null_mut(),
            );
            assert_ne!(srv, INVALID_HANDLE_VALUE);
            let cli = CreateFileW(
                pipe_name.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                0,
                null_mut(),
                OPEN_EXISTING,
                0,
                null_mut(),
            );
            assert_ne!(cli, INVALID_HANDLE_VALUE);
            let _ = file::ConnectNamedPipe(srv, null_mut());
            let (tx3, rx3) = mpsc::channel();
            let srv_addr = srv as usize;
            let pipe_worker = std::thread::spawn(move || {
                let tid = teb::thread_id();
                let h_thr = handles::insert(crate::thread::ensure_current_thread_object());
                tx3.send((tid, h_thr as usize)).unwrap();
                let mut buf = [0u8; 32];
                let mut got = 0u32;
                let ok = ReadFile(
                    srv_addr as HANDLE,
                    buf.as_mut_ptr().cast(),
                    buf.len() as u32,
                    &mut got,
                    null_mut(),
                );
                (ok, teb::last_error(), got)
            });
            let (ptid, pthr_addr) = rx3.recv().unwrap();
            let deadline = Instant::now() + Duration::from_secs(3);
            while !file::thread_io_pending(ptid) && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(1));
            }
            assert!(file::thread_io_pending(ptid));
            sb = iosb_sentinel();
            assert_eq!(
                NtCancelSynchronousIoFile(
                    pthr_addr as HANDLE,
                    null(),
                    (&mut sb as *mut IoStatusBlock).cast()
                ),
                STATUS_SUCCESS
            );
            assert_eq!((sb.status, sb.information), (STATUS_SUCCESS, 0));
            assert_eq!(pipe_worker.join().unwrap(), (FALSE, ERROR_OPERATION_ABORTED, 0));
            assert_eq!(CloseHandle(pthr_addr as HANDLE), TRUE);
            assert_eq!(CloseHandle(cli), TRUE);
            assert_eq!(CloseHandle(srv), TRUE);
        }
    }
}
