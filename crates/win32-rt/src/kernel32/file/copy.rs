//! Checked copies of the default data stream. Adapted from Wine 12.0-rc2
//! dlls/kernelbase/file.c (copy_file) and include/winbase.h.
//! The legacy callback follows Microsoft Learn, LPPROGRESS_ROUTINE
//! (winbase.h), including the ninth Win64 argument and stop policy.
//! Copyright 1993 John Burton, 1996, 2004 Alexandre Julliard, 2008 Jeff Zaroyko.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;

const FAIL_IF_EXISTS: u32 = 1;
const RESTARTABLE: u32 = 2;
const OPEN_SOURCE_FOR_WRITE: u32 = 4;
const ALLOW_DECRYPTED_DESTINATION: u32 = 8;
const COPY_SYMLINK: u32 = 0x800;
const NO_BUFFERING: u32 = 0x1000;
const ERROR_REQUEST_ABORTED: u32 = 1235;
const ERROR_REQUEST_PAUSED: u32 = 3050;
const CHUNK_SIZE: usize = 65536;

struct CopyHandle {
    handle: HANDLE,
    file: Arc<FileObj>,
}

impl CopyHandle {
    fn open(name: &str, access: u32, disposition: u32) -> Result<Self, u32> {
        if path::device_name(name).is_some()
            || normalize_pipe_name(name).is_some()
            || is_raw_device(name)?
        {
            return Err(err::ERROR_INVALID_NAME);
        }
        // Wine allows all three sharing modes on the source, including
        // reads from an existing FILE_FLAG_DELETE_ON_CLOSE handle.
        let share = if disposition == OPEN_EXISTING { 7 } else { 3 };
        let handle = create_file_inner(name, access, share, disposition, 0, 0)?;
        if let Some(file) = get_file(handle).filter(|f| f.kind == FileKind::Disk) {
            return Ok(Self { handle, file });
        }
        handles::close(handle);
        Err(err::ERROR_INVALID_HANDLE)
    }

    fn verify_target(&self) -> Result<(), u32> {
        let denied = err::ERROR_ACCESS_DENIED;
        let host = self.file.host_path.as_ref().ok_or(denied)?;
        let info = self.file.file().metadata().map_err(|e| io_err(&e))?;
        if self.file.is_protected_native()
            || !host.metadata().is_ok_and(|named| same_file(&named, &info))
        {
            return Err(denied);
        }
        attrs::validate_open_file(self.file.file(), &self.file.win_path, &info)
    }

    fn remove(self) -> Result<(), u32> {
        // Release our own sharing reservation, retaining inode identity
        // across the last handle close. Guest-held duplicates still count.
        let pin = self.file.file().try_clone().map_err(|e| io_err(&e))?;
        let guest = self.file.win_path.clone();
        drop(self);
        sharing::remove_pinned(&guest, &pin)
    }
}

impl Drop for CopyHandle {
    fn drop(&mut self) {
        if get_file(self.handle).is_some_and(|f| Arc::ptr_eq(&f, &self.file)) {
            handles::close(self.handle);
        }
    }
}

fn same_file(a: &std::fs::Metadata, b: &std::fs::Metadata) -> bool {
    (a.dev(), a.ino()) == (b.dev(), b.ino())
}

#[derive(Default)]
struct Options {
    flags: u32,
    cancel: *const BOOL,
    callback: usize,
    context: usize,
    legacy: bool,
    move_source: bool,
    keep_partial: bool,
}

#[derive(Clone, Copy, Default)]
pub(super) struct Progress {
    callback: usize,
    context: usize,
}

impl Progress {
    pub(super) fn new(callback: LPCVOID, context: LPVOID) -> Self {
        Self {
            callback: callback as usize,
            context: context as usize,
        }
    }

    fn options(self, flags: u32) -> Options {
        Options {
            callback: self.callback,
            context: self.context,
            legacy: true,
            flags,
            ..Options::default()
        }
    }
}

// Win64 COPYFILE2_MESSAGE. For the four data transfer notifications the
// union shares its leading stream number, flags and pair of live handles.
#[repr(C)]
struct Message {
    kind: u32,
    padding: u32,
    stream_number: u32,
    flags: u32,
    source: HANDLE,
    destination: HANDLE,
    values: [u64; 6],
}

impl Options {
    fn poll(&self) -> Result<(), u32> {
        if self.cancel.is_null() {
            return Ok(());
        }
        use crate::kernel32::memory::{guest_io_accessible, read_guest_io_bytes};
        let mut flag = [0u8; 4];
        if !guest_io_accessible(self.cancel as usize, flag.len(), false) {
            return Err(err::ERROR_NOACCESS);
        }
        unsafe { read_guest_io_bytes(self.cancel.cast(), &mut flag) }.map_err(errno_to_win32)?;
        if BOOL::from_le_bytes(flag) != FALSE {
            return Err(ERROR_REQUEST_ABORTED);
        }
        Ok(())
    }

    fn notify(
        &mut self,
        kind: u32,
        source: HANDLE,
        destination: HANDLE,
        values: [u64; 6],
    ) -> Result<(), u32> {
        self.poll()?;
        if self.callback == 0 {
            return Ok(());
        }
        // A previous callback can unload the module that supplied it.
        if (!self.legacy || matches!(kind, 2 | 3))
            && !crate::kernel32::threadpool::valid_callback(self.callback)
        {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        let message = Message {
            kind,
            padding: 0,
            stream_number: 1,
            flags: 0,
            source,
            destination,
            values,
        };
        let action = if self.legacy {
            let (total, transferred, reason) = match kind {
                3 => (values[0], 0, 1),         // CALLBACK_STREAM_SWITCH
                2 => (values[2], values[5], 0), // CALLBACK_CHUNK_FINISHED
                _ => return Ok(()),
            };
            let args = [
                total,
                transferred,
                total,
                transferred,
                1,
                reason,
                source as u64,
                destination as u64,
                self.context as u64,
            ];
            unsafe { crate::call_guest9(self.callback, args) }.ok_or_else(|| {
                log::warn!("CopyFileEx requires a dispatcher with nine Win64 argument slots");
                err::ERROR_NOT_SUPPORTED
            })? as u32
        } else {
            unsafe {
                crate::call_guest8(
                    self.callback,
                    std::ptr::addr_of!(message) as u64,
                    self.context as u64,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                ) as u32
            }
        };
        match action {
            0 => {}
            1 => return Err(ERROR_REQUEST_ABORTED), // CANCEL
            2 | 4 if action == 2 || !self.legacy => {
                // STOP or PAUSE
                self.keep_partial = true;
                return Err(if action == 2 {
                    ERROR_REQUEST_ABORTED
                } else {
                    ERROR_REQUEST_PAUSED
                });
            }
            3 => self.callback = 0, // QUIET
            _ => return Err(err::ERROR_INVALID_PARAMETER),
        }
        self.poll()
    }
}

fn transfer(source: &str, destination: &str, mut options: Options) -> Result<(), u32> {
    if source.is_empty() || destination.is_empty() {
        return Err(err::ERROR_PATH_NOT_FOUND);
    }
    let flags = options.flags;
    if flags
        & !(FAIL_IF_EXISTS
            | OPEN_SOURCE_FOR_WRITE
            | ALLOW_DECRYPTED_DESTINATION
            | NO_BUFFERING
            | RESTARTABLE
            | COPY_SYMLINK)
        != 0
    {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    if flags & (RESTARTABLE | COPY_SYMLINK) != 0 {
        log::warn!("CopyFile: restart data and link recreation are unsupported ({flags:#x})");
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    if options.callback != 0 && !crate::kernel32::threadpool::valid_callback(options.callback) {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    options.poll()?;
    let access = if flags & OPEN_SOURCE_FOR_WRITE != 0 {
        GENERIC_READ | GENERIC_WRITE
    } else {
        GENERIC_READ
    };
    let source = CopyHandle::open(source, access, OPEN_EXISTING)?;
    let src = source.file.file();
    let info = src.metadata().map_err(|e| io_err(&e))?;
    if !info.is_file() {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    // Opening without O_TRUNC lets us validate the actual destination's
    // identity before modifying it, including hard links and live symlinks.
    let disposition = if flags & FAIL_IF_EXISTS != 0 {
        CREATE_NEW
    } else {
        OPEN_ALWAYS
    };
    let target = CopyHandle::open(destination, GENERIC_WRITE, disposition)?;
    let created = teb::last_error() != err::ERROR_ALREADY_EXISTS;
    let dst = target.file.file();
    let dest_info = dst.metadata().map_err(|e| io_err(&e))?;
    if same_file(&info, &dest_info) {
        return Err(err::ERROR_SHARING_VIOLATION);
    }
    let total = info.len();
    let mut started = false;
    let result = (|| -> Result<(), u32> {
        if !dest_info.is_file() || (!created && dest_info.permissions().readonly()) {
            return Err(err::ERROR_ACCESS_DENIED);
        }
        if flags & NO_BUFFERING != 0 {
            for fd in [src.as_raw_fd(), dst.as_raw_fd()] {
                if unsafe { libc::fcntl(fd, libc::F_NOCACHE, 1) } < 0 {
                    return Err(errno_to_win32(last_errno()));
                }
            }
        }
        let (hs, hd) = (source.handle, target.handle);
        // A final QUIET callback may still rename the target. Continue
        // checking the pinned file even after notifications are disabled.
        let check_destination = options.callback != 0;
        options.notify(3, hs, hd, [total, total, 0, 0, 0, 0])?;
        target.verify_target()?;
        // Check known conflicts before truncating an existing destination.
        // No registry guard may survive a callback or a second file lookup.
        drop(ranges::access(
            &source.file,
            Some(0),
            total as usize,
            false,
        )?);
        drop(ranges::access(
            &target.file,
            Some(0),
            total.max(dest_info.len()) as usize,
            true,
        )?);
        dst.set_len(0).map_err(|e| io_err(&e))?;
        started = true;
        let mut buffer = vec![0u8; CHUNK_SIZE.min(total as usize)];
        let mut transferred = 0;
        let mut chunk = 0;
        while transferred < total {
            let count = (total - transferred).min(CHUNK_SIZE as u64);
            options.notify(1, hs, hd, [chunk, count, total, total, 0, 0])?;
            let bytes = &mut buffer[..count as usize];
            {
                let _read = ranges::access(&source.file, Some(transferred), bytes.len(), false)?;
                src.read_exact_at(bytes, transferred)
                    .map_err(|e| io_err(&e))?;
            }
            {
                if check_destination {
                    target.verify_target()?;
                }
                let _write = ranges::access(&target.file, Some(transferred), bytes.len(), true)?;
                dst.write_all_at(bytes, transferred)
                    .map_err(|e| io_err(&e))?;
            }
            transferred += count;
            options.notify(
                2,
                hs,
                hd,
                [chunk, count, total, transferred, total, transferred],
            )?;
            chunk += 1;
        }
        target.verify_target()?;
        let mut times = std::fs::FileTimes::new();
        if let Ok(t) = info.modified() {
            times = times.set_modified(t);
        }
        if let Ok(t) = info.accessed() {
            times = times.set_accessed(t);
        }
        dst.set_times(times).map_err(|e| io_err(&e))?;
        if info.permissions().readonly() {
            let mut permissions = dest_info.permissions();
            permissions.set_readonly(true);
            dst.set_permissions(permissions).map_err(|e| io_err(&e))?;
        }
        let src_name = source.file.win_path.rsplit('\\').next().unwrap_or_default();
        // Darwin can move a file's birth time backwards when restoring
        // an older modification time. Record the post-copy identity.
        let copied = dst.metadata().map_err(|e| io_err(&e))?;
        attrs::remember(&copied, meta_attrs(&info, src_name), destination);
        options.notify(4, hs, hd, [total, transferred, total, transferred, 0, 0])
    })();
    if !options.keep_partial
        && result.is_err()
        && (created || (started && result == Err(ERROR_REQUEST_ABORTED)))
    {
        let _ = target.remove();
    } else if result.is_ok() && options.move_source {
        target.verify_target()?;
        source.remove()?;
    }
    result
}

pub(super) fn plain(source: &str, destination: &str, exclusive: bool) -> Result<(), u32> {
    transfer(
        source,
        destination,
        Options {
            flags: u32::from(exclusive),
            ..Options::default()
        },
    )
}

pub(super) fn report(result: Result<(), u32>) -> BOOL {
    match result {
        Ok(()) => {
            set_err(0);
            TRUE
        }
        Err(e) => {
            set_err(e);
            FALSE
        }
    }
}

pub(super) fn move_across(
    source: &str,
    destination: &str,
    exclusive: bool,
    progress: Progress,
) -> Result<(), u32> {
    let mut options = progress.options(u32::from(exclusive));
    options.move_source = true;
    transfer(source, destination, options)
}

pub(super) unsafe fn legacy(
    source: Option<String>,
    destination: Option<String>,
    progress: Progress,
    cancel: *const BOOL,
    flags: u32,
) -> BOOL {
    let (Some(source), Some(destination)) = (source, destination) else {
        return report(Err(err::ERROR_INVALID_PARAMETER));
    };
    let mut options = progress.options(flags);
    options.cancel = cancel;
    report(transfer(&source, &destination, options))
}

pub(super) unsafe fn extended(src: LPCWSTR, dst: LPCWSTR, params: *const c_void) -> HRESULT {
    let mut options = Options::default();
    if !params.is_null() {
        // Snapshot the complete packed parameter block before resolving
        // either path. A guest callback may change its contents later.
        use crate::kernel32::memory::{guest_io_accessible, read_guest_io_bytes};
        let mut block = [0u8; 32];
        if !guest_io_accessible(params as usize, block.len(), false)
            || read_guest_io_bytes(params.cast(), &mut block).is_err()
        {
            set_err(err::ERROR_NOACCESS);
            return (0x8007_0000 | err::ERROR_NOACCESS) as HRESULT;
        }
        let p = block.as_ptr();
        if p.cast::<u32>().read_unaligned() < 32 {
            set_err(err::ERROR_INVALID_PARAMETER);
            return E_INVALIDARG;
        }
        options.flags = p.add(4).cast::<u32>().read_unaligned();
        options.cancel = p.add(8).cast::<*const BOOL>().read_unaligned();
        options.callback = p.add(16).cast::<usize>().read_unaligned();
        options.context = p.add(24).cast::<usize>().read_unaligned();
    }
    let result = match (from_wide_opt(src), from_wide_opt(dst)) {
        (Some(source), Some(destination)) => transfer(&source, &destination, options),
        _ => Err(err::ERROR_INVALID_PARAMETER),
    };
    if report(result) != FALSE {
        S_OK
    } else {
        (0x8007_0000 | (teb::last_error() & 0xffff)) as HRESULT
    }
}

pub(super) fn replace(
    original: Option<String>,
    replacement: Option<String>,
    backup: Option<String>,
    flags: u32,
) -> BOOL {
    let (Some(old), Some(new)) = (original, replacement) else {
        return report(Err(err::ERROR_INVALID_PARAMETER));
    };
    let result = (|| -> Result<(), u32> {
        if old.is_empty() || new.is_empty() || flags & !7 != 0 {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        let first = host_path(&old)?;
        let second = host_path(&new)?;
        if path::is_protected_host_remove_or_rename(&first)
            || path::is_protected_host_remove_or_rename(&second)
        {
            return Err(err::ERROR_ACCESS_DENIED);
        }
        let old_info = first.metadata().map_err(|_| not_found_err(&first))?;
        let new_info = second.metadata().map_err(|_| not_found_err(&second))?;
        if !old_info.is_file() || !new_info.is_file() || old_info.permissions().readonly() {
            return Err(err::ERROR_ACCESS_DENIED);
        }
        if same_file(&old_info, &new_info) {
            return Err(err::ERROR_SHARING_VIOLATION);
        }
        if let Some(backup) = backup {
            if host_path(&backup)?
                .metadata()
                .is_ok_and(|m| same_file(&new_info, &m))
            {
                return Err(err::ERROR_SHARING_VIOLATION);
            }
            plain(&old, &backup, false)?;
        }
        let mut mode = MOVEFILE_REPLACE_EXISTING;
        if flags & 1 != 0 {
            mode |= MOVEFILE_WRITE_THROUGH;
        }
        if move_file(&new, &old, mode) == FALSE {
            return Err(teb::last_error());
        }
        Ok(())
    })();
    report(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct LegacyTrace {
        calls: Vec<[u64; 6]>,
        action: u32,
        cancel: *mut BOOL,
        replace: Option<(PathBuf, PathBuf)>,
        bad: bool,
    }

    unsafe extern "win64" fn legacy_progress(
        size: u64,
        transferred: u64,
        stream_size: u64,
        stream_bytes: u64,
        stream: u64,
        reason: u64,
        source: u64,
        destination: u64,
        data: u64,
    ) -> u64 {
        let trace = &mut *(data as *mut LegacyTrace);
        trace
            .calls
            .push([size, transferred, stream_size, stream_bytes, stream, reason]);
        trace.bad |= source == destination
            || get_file(source as HANDLE).is_none()
            || get_file(destination as HANDLE).is_none();
        if reason != 0 {
            return 0;
        }
        if !trace.cancel.is_null() {
            trace.cancel.write_unaligned(TRUE);
        }
        if let Some((old, new)) = trace.replace.take() {
            trace.bad |= std::fs::rename(&old, &new)
                .and_then(|()| std::fs::write(&old, b"replacement"))
                .is_err();
        }
        0xaabb_ccdd_0000_0000 | u64::from(trace.action)
    }

    #[test]
    fn nine_slot_progress_callbacks_count_real_chunks_and_distinguish_cancel_stop_quiet() {
        let _dispatcher = crate::tests::install_test_guest_dispatcher(None);
        let _xmm = crate::tests::install_test_guest_xmm_dispatcher(None);
        let dir = std::env::temp_dir().join(format!("port-copy-legacy-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let _mount = path::tests::scoped_mount_for_test(r"Q:\legacy-progress", &dir);
        let source = dir.join("source");
        let target = dir.join("target");
        let buf = vec![0x51u8; CHUNK_SIZE + 11];
        std::fs::write(&source, &buf).unwrap();
        let src = to_wide_z(r"Q:\legacy-progress\source");
        let dst = to_wide_z(r"Q:\legacy-progress\target");
        let null = std::ptr::null_mut();
        let callback = legacy_progress as *const () as LPCVOID;
        unsafe {
            for flags in [RESTARTABLE, COPY_SYMLINK] {
                assert_eq!(
                    CopyFileExW(
                        src.as_ptr(),
                        dst.as_ptr(),
                        null,
                        null,
                        std::ptr::null_mut(),
                        flags
                    ),
                    FALSE
                );
                assert_eq!(teb::last_error(), err::ERROR_NOT_SUPPORTED);
            }
            assert_eq!(
                CopyFileExW(
                    src.as_ptr(),
                    dst.as_ptr(),
                    1usize as LPCVOID,
                    null,
                    std::ptr::null_mut(),
                    0
                ),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(
                CopyFileExW(
                    src.as_ptr(),
                    dst.as_ptr(),
                    null,
                    null,
                    1usize as *mut BOOL,
                    0
                ),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);
            assert!(!target.exists());
            let total = buf.len() as u64;
            let part = CHUNK_SIZE as u64;
            let mut trace = LegacyTrace::default();
            let context = std::ptr::addr_of_mut!(trace).cast();
            for action in [0, 1, 2, 3] {
                trace = LegacyTrace {
                    action,
                    ..LegacyTrace::default()
                };
                let ok = CopyFileExW(
                    src.as_ptr(),
                    dst.as_ptr(),
                    callback,
                    context,
                    std::ptr::null_mut(),
                    FAIL_IF_EXISTS,
                );
                if matches!(action, 1 | 2) {
                    assert_eq!(ok, FALSE);
                    assert_eq!(teb::last_error(), ERROR_REQUEST_ABORTED);
                } else {
                    assert_eq!(ok, TRUE);
                }
                assert!(!trace.bad);
                assert_eq!(trace.calls[0], [total, 0, total, 0, 1, 1]);
                assert_eq!(trace.calls[1], [total, part, total, part, 1, 0]);
                assert_eq!(trace.calls.len(), if action == 0 { 3 } else { 2 });
                if action == 0 {
                    assert_eq!(trace.calls[2], [total, total, total, total, 1, 0]);
                }
                if action == 1 {
                    assert!(!target.exists());
                } else {
                    assert_eq!(
                        std::fs::read(&target).unwrap(),
                        if action == 2 {
                            &buf[..CHUNK_SIZE]
                        } else {
                            &buf[..]
                        }
                    );
                    std::fs::remove_file(&target).unwrap();
                }
            }
            let mut raw = [0u8; 6];
            raw[0] = 0x7e;
            raw[5] = 0x7e;
            let flag = raw.as_mut_ptr().add(1).cast::<BOOL>();
            trace = LegacyTrace {
                cancel: flag,
                ..LegacyTrace::default()
            };
            assert_eq!(
                CopyFileExA(
                    b"Q:\\legacy-progress\\source\0".as_ptr(),
                    b"Q:\\legacy-progress\\target\0".as_ptr(),
                    callback,
                    context,
                    flag,
                    0
                ),
                FALSE
            );
            assert_eq!(
                (teb::last_error(), trace.calls.len()),
                (ERROR_REQUEST_ABORTED, 2)
            );
            assert_eq!((raw[0], raw[5], flag.read_unaligned()), (0x7e, 0x7e, TRUE));
            assert!(!target.exists());
            assert_eq!(std::fs::read(&source).unwrap(), buf);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn copy_callbacks_cannot_unlink_replacements_or_truncate_locked_files() {
        let _dispatcher = crate::tests::install_test_guest_dispatcher(None);
        let _xmm = crate::tests::install_test_guest_xmm_dispatcher(None);
        let dir = std::env::temp_dir().join(format!("port-copy-pinned-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let _mount = path::tests::scoped_mount_for_test(r"Q:\pinned-copy", &dir);
        let source = dir.join("source");
        let target = dir.join("target");
        let src = r"Q:\pinned-copy\source";
        let dst = r"Q:\pinned-copy\target";
        let buf = b"input contents";
        std::fs::write(&source, buf).unwrap();
        std::fs::write(&target, b"keep").unwrap();
        unsafe {
            for locked in [src, dst] {
                let h = create_file(locked, GENERIC_READ, OPEN_EXISTING, 0).unwrap();
                assert_eq!(LockFile(h, 0, 0, 1, 0), TRUE);
                assert_eq!(plain(src, dst, false), Err(ranges::VIOLATION));
                assert_eq!(std::fs::read(&target).unwrap(), b"keep");
                assert!(handles::close(h));
            }
            std::fs::remove_file(&target).unwrap();
            let mut trace = LegacyTrace {
                action: 1,
                replace: Some((target.clone(), dir.join("moved-target"))),
                ..LegacyTrace::default()
            };
            let cb = Progress::new(
                legacy_progress as *const () as LPCVOID,
                std::ptr::addr_of_mut!(trace).cast(),
            );
            assert_eq!(move_across(src, dst, true, cb), Err(ERROR_REQUEST_ABORTED));
            assert!(!trace.bad);
            assert_eq!(std::fs::read(&source).unwrap(), buf);
            assert_eq!(std::fs::read(&target).unwrap(), b"replacement");
            assert_eq!(std::fs::read(dir.join("moved-target")).unwrap(), buf);
            std::fs::remove_file(&target).unwrap();
            // QUIET suppresses further callbacks, but cannot permit
            // another chunk to be written after a target substitution.
            let moved = dir.join("quiet-target");
            let data = vec![0x4cu8; CHUNK_SIZE + 7];
            std::fs::write(&source, &data).unwrap();
            trace = LegacyTrace {
                action: 3,
                replace: Some((target.clone(), moved.clone())),
                ..LegacyTrace::default()
            };
            assert_eq!(
                move_across(src, dst, true, cb),
                Err(err::ERROR_ACCESS_DENIED)
            );
            assert!(!trace.bad);
            assert_eq!(trace.calls.len(), 2);
            assert_eq!(std::fs::read(&source).unwrap(), data);
            assert_eq!(std::fs::read(&target).unwrap(), b"replacement");
            assert_eq!(std::fs::metadata(moved).unwrap().len(), CHUNK_SIZE as u64);
            std::fs::remove_file(&target).unwrap();
            std::fs::write(&source, buf).unwrap();
            trace = LegacyTrace {
                replace: Some((source.clone(), dir.join("moved-source"))),
                ..LegacyTrace::default()
            };
            assert_eq!(
                move_across(src, dst, true, cb),
                Err(err::ERROR_ACCESS_DENIED)
            );
            assert!(!trace.bad);
            assert_eq!(std::fs::read(&source).unwrap(), b"replacement");
            assert_eq!(std::fs::read(&target).unwrap(), buf);
            assert_eq!(std::fs::read(dir.join("moved-source")).unwrap(), buf);
            std::fs::remove_file(&target).unwrap();
            trace = LegacyTrace::default();
            assert_eq!(move_across(src, dst, true, cb), Ok(()));
            assert_eq!(trace.calls.len(), 2);
            assert!(!source.exists());
            assert_eq!(std::fs::read(&target).unwrap(), b"replacement");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[derive(Default)]
    struct Trace {
        events: Vec<u32>,
        chunks: Vec<(u64, u64, u64)>,
        action: u32,
        bad_handle: bool,
    }

    unsafe extern "win64" fn progress(
        message: u64,
        context: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        let message = &*(message as *const Message);
        let trace = &mut *(context as *mut Trace);
        trace.events.push(message.kind);
        trace.bad_handle |= get_file(message.source).is_none()
            || get_file(message.destination).is_none()
            || message.stream_number != 1;
        let mut action = 0;
        if message.kind == 2 {
            trace
                .chunks
                .push((message.values[0], message.values[1], message.values[5]));
            action = trace.action;
        }
        0xaaaa_5555_0000_0000 | u64::from(action)
    }

    #[test]
    fn copy_file2_streams_real_data_and_obeys_cancel_quiet_and_stop() {
        let _dispatcher = crate::tests::install_test_guest_dispatcher(None);
        let dir = std::env::temp_dir().join(format!("port-copy-events-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let _mount = path::tests::scoped_mount_for_test(r"Q:\copy-events", &dir);
        let src = to_wide_z(r"Q:\copy-events\source.dat");
        let dst = to_wide_z(r"Q:\copy-events\target.dat");
        let data: Vec<u8> = (0..CHUNK_SIZE + 9).map(|n| (n % 251) as u8).collect();
        let target = dir.join("target.dat");
        std::fs::write(dir.join("source.dat"), &data).unwrap();
        assert_eq!(std::mem::size_of::<Message>(), 80);
        let mut raw = [0xccu8; 34];
        let mut flag = [0xaau8; 6];
        unsafe {
            let p = raw.as_mut_ptr().add(1);
            let cancel = flag.as_mut_ptr().add(1).cast::<BOOL>();
            p.cast::<u32>().write_unaligned(31);
            assert_eq!(
                CopyFile2(src.as_ptr(), dst.as_ptr(), p.cast()),
                E_INVALIDARG
            );
            assert!(!target.exists());
            p.cast::<u32>().write_unaligned(32);
            p.add(4).cast::<u32>().write_unaligned(0);
            p.add(8).cast::<*mut BOOL>().write_unaligned(cancel);
            p.add(16)
                .cast::<usize>()
                .write_unaligned(progress as *const () as usize);
            let mut trace = Trace::default();
            p.add(24).cast::<*mut Trace>().write_unaligned(&mut trace);
            cancel.write_unaligned(TRUE);
            let aborted = (0x8007_0000 | ERROR_REQUEST_ABORTED) as HRESULT;
            assert_eq!(CopyFile2(src.as_ptr(), dst.as_ptr(), p.cast()), aborted);
            assert!(trace.events.is_empty());
            assert!(!target.exists());
            cancel.write_unaligned(FALSE);
            assert_eq!(CopyFile2(src.as_ptr(), dst.as_ptr(), p.cast()), S_OK);
            assert_eq!(trace.events, [3, 1, 2, 1, 2, 4]);
            assert_eq!(trace.chunks, [(0, 65536, 65536), (1, 9, 65545)]);
            assert!(!trace.bad_handle);
            assert_eq!(std::fs::read(&target).unwrap(), data);
            std::fs::remove_file(&target).unwrap();

            for action in [1, 2, 3] {
                trace = Trace {
                    action,
                    ..Trace::default()
                };
                p.add(24).cast::<*mut Trace>().write_unaligned(&mut trace);
                let result = CopyFile2(src.as_ptr(), dst.as_ptr(), p.cast());
                assert_eq!(trace.events, [3, 1, 2]);
                assert_eq!(result, if action == 3 { S_OK } else { aborted });
                match action {
                    1 => assert!(!target.exists()),
                    2 => assert_eq!(std::fs::read(&target).unwrap(), data[..CHUNK_SIZE]),
                    _ => assert_eq!(std::fs::read(&target).unwrap(), data),
                }
                if target.exists() {
                    std::fs::remove_file(&target).unwrap();
                }
            }
        }
        assert_eq!(
            (raw[0], raw[33], flag[0], flag[5]),
            (0xcc, 0xcc, 0xaa, 0xaa)
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn copy_and_replace_validate_aliases_backup_and_existing_destination() {
        let dir = std::env::temp_dir().join(format!("port-copy-replace-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let _mount = path::tests::scoped_mount_for_test(r"Q:\copy-replace", &dir);
        let src = b"Q:\\copy-replace\\source\0".as_ptr();
        let alias = b"Q:\\copy-replace\\alias\0".as_ptr();
        let dst = b"Q:\\copy-replace\\target\0".as_ptr();
        let backup = b"Q:\\copy-replace\\backup\0".as_ptr();
        let missing = b"Q:\\copy-replace\\missing\\backup\0".as_ptr();
        let source = dir.join("source");
        let target = dir.join("target");
        std::fs::write(&source, b"new data").unwrap();
        std::fs::hard_link(&source, dir.join("alias")).unwrap();
        let null = std::ptr::null_mut();
        unsafe {
            assert_eq!(CopyFileA(src, alias, FALSE), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_SHARING_VIOLATION);
            assert_eq!(std::fs::read(&source).unwrap(), b"new data");
            let mut cancel = TRUE;
            assert_eq!(CopyFileExA(src, dst, null, null, &mut cancel, 0), FALSE);
            assert_eq!(teb::last_error(), ERROR_REQUEST_ABORTED);
            assert!(!target.exists());
            cancel = FALSE;
            assert_eq!(
                CopyFileExA(src, dst, null, null, &mut cancel, FAIL_IF_EXISTS),
                TRUE
            );
            assert_eq!(CopyFileA(src, dst, TRUE), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_FILE_EXISTS);
            std::fs::write(&target, b"old").unwrap();
            assert_eq!(ReplaceFileA(dst, src, missing, 0, null, null), FALSE);
            assert_eq!(ReplaceFileA(dst, src, alias, 0, null, null), FALSE);
            assert_eq!(std::fs::read(&source).unwrap(), b"new data");
            assert_eq!(std::fs::read(&target).unwrap(), b"old");
            assert_eq!(ReplaceFileA(dst, src, backup, 0, null, null), TRUE);
            assert!(!source.exists());
            assert_eq!(std::fs::read(&target).unwrap(), b"new data");
            assert_eq!(std::fs::read(dir.join("backup")).unwrap(), b"old");
            assert_eq!(MoveFileWithProgressA(backup, src, null, null, 0), TRUE);
            assert_eq!(std::fs::read(&source).unwrap(), b"old");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}
