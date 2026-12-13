//! Legacy I/O callbacks. Adapted from Wine 12.0-rc2,
//! dlls/kernel32/sync.c and dlls/ntdll/threadpool.c.
//! Copyright 1998 Alexandre Julliard, 2006 Robert Shearman,
//! 2014-2016 Sebastian Lackner.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;

/// The legacy completion port belongs to the default thread pool. It does
/// not use StartThreadpoolIo credits. Wine accepts and ignores Flags.
pub(crate) fn bind_file_callback(
    h: HANDLE,
    callback: *const c_void,
    _flags: u32,
) -> Result<(), u32> {
    if !crate::kernel32::threadpool::valid_callback(callback as usize) {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let binding = if let Some(file) = get_file(h) {
        if file.flags & 0x4000_0000 == 0
            || !matches!(file.kind, FileKind::Disk | FileKind::Dir | FileKind::Pipe)
        {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        Arc::clone(&file.completion)
    } else {
        lookup_io_completion_binding(h).ok_or(err::ERROR_INVALID_HANDLE)?
    };
    bind(&binding, callback)
}

/// Keep the caller's validated file pinned across registration. A numeric
/// handle can be closed or reused between validation and binding.
pub(crate) fn bind_regular_file_callback(
    file: &FileObj,
    callback: *const c_void,
    _flags: u32,
) -> Result<(), u32> {
    if file.flags & 0x4000_0000 == 0
        || file.kind != FileKind::Disk
        || !crate::kernel32::threadpool::valid_callback(callback as usize)
    {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    bind(&file.completion, callback)
}

fn bind(binding: &IoCompletionBinding, callback: *const c_void) -> Result<(), u32> {
    let mut sink = binding.sink.lock().unwrap();
    if sink.is_some() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    *sink = Some(CompletionSink::LegacyCallback(callback as usize));
    Ok(())
}

pub unsafe extern "win64" fn BindIoCompletionCallback(
    h: HANDLE,
    callback: *const c_void,
    flags: u32,
) -> BOOL {
    match super::bind_file_callback(h, callback, flags) {
        Ok(()) => TRUE,
        Err(error) => {
            set_err(error);
            FALSE
        }
    }
}

/// Publish status and signal events before submitting to a Windows pool
/// worker. The completion context is opaque and may no longer be readable.
pub(super) fn dispatch(callback: usize, context: usize, status: usize, bytes: usize) {
    let error = ntstatus_to_win32_local(status);
    let count = if error == 0 { bytes as u32 } else { 0 };
    crate::kernel32::threadpool::submit(Box::new(move || unsafe {
        if !crate::kernel32::threadpool::valid_callback(callback) {
            // A module can unload after registration, before dispatch.
            log::warn!("BindIoCompletionCallback target is no longer executable");
            return;
        }
        crate::call_guest8(
            callback,
            u64::from(error),
            u64::from(count),
            context as u64,
            0,
            0,
            0,
            0,
            0,
        );
    }));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    #[test]
    fn legacy_io_callback_is_exclusive_and_receives_error_count_context_on_a_pool_thread() {
        static RESULTS: Mutex<Vec<(u32, u32, usize, std::thread::ThreadId)>> =
            Mutex::new(Vec::new());
        static READY: Condvar = Condvar::new();

        unsafe extern "win64" fn cb(error: u32, count: u32, ov: *mut OVERLAPPED) {
            RESULTS
                .lock()
                .unwrap()
                .push((error, count, ov as usize, std::thread::current().id()));
            READY.notify_all();
        }
        fn result() -> (u32, u32, usize, std::thread::ThreadId) {
            let (mut rows, _) = READY
                .wait_timeout_while(RESULTS.lock().unwrap(), Duration::from_secs(5), |v| {
                    v.is_empty()
                })
                .unwrap();
            assert_eq!(rows.len(), 1);
            rows.remove(0)
        }

        let bind: unsafe extern "win64" fn(HANDLE, *const c_void, u32) -> BOOL =
            BindIoCompletionCallback;
        assert_eq!(
            crate::lookup("kernel32.dll", "BindIoCompletionCallback"),
            Some(bind as *const ())
        );
        let dir = std::env::temp_dir().join(format!("port-io-cb-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let _mount = path::tests::scoped_mount_for_test(r"Q:\io-cb", &dir);
        let path = to_wide_z(r"Q:\io-cb\sample");
        let callback = cb as *const c_void;
        unsafe {
            assert_eq!(bind(null_mut(), callback, 0), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
            let h = CreateFileW(
                path.as_ptr(),
                GENERIC_WRITE,
                3,
                null_mut(),
                CREATE_NEW,
                0,
                null_mut(),
            );
            assert_ne!(h, INVALID_HANDLE_VALUE);
            assert_eq!(bind(h, callback, 0), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert!(handles::close(h));

            let h = CreateFileW(
                path.as_ptr(),
                GENERIC_WRITE,
                3,
                null_mut(),
                OPEN_EXISTING,
                0x4000_0000,
                null_mut(),
            );
            assert_ne!(h, INVALID_HANDLE_VALUE);
            assert_eq!(bind(h, null(), 0), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            let data = [0u8; 16];
            assert_eq!(bind(h, data.as_ptr().cast(), 0), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(bind(h, callback, 12345), TRUE);
            assert_eq!(bind(h, callback, 0), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert!(CreateIoCompletionPort(h, null_mut(), 1, 1).is_null());
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            let mut ov: OVERLAPPED = std::mem::zeroed();
            let mut written = 0;
            assert_eq!(
                WriteFile(h, b"data".as_ptr().cast(), 4, &mut written, &mut ov),
                TRUE
            );
            let addr = std::ptr::addr_of_mut!(ov) as usize;
            let (error, count, context, worker) = result();
            assert_eq!((error, count, context, written), (0, 4, addr, 4));
            assert_ne!(worker, std::thread::current().id());

            prepare_overlapped_pending(&mut ov);
            assert!(complete_overlapped_io(
                h,
                &mut ov,
                STATUS_CANCELLED,
                3,
                false
            ));
            assert!(handles::close(h));
            let (error, count, context, _) = result();
            assert_eq!((error, count, context), (ERROR_OPERATION_ABORTED, 0, addr));
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}
