//! File queue notification order and caller cancellation. Adapted from Wine
//! 12.0-rc2 dlls/setupapi/queue.c, copyright 2002 Alexandre Julliard for
//! CodeWeavers. The callback can explicitly skip all pending operations.
//! Mapped operations use the same staged copy and guest file providers as direct installs.
//! SPDX-License-Identifier: LGPL-2.1-or-later
use super::*;
use crate::teb::last_error;
use std::ptr::null;

// The unsuffixed name forwards to the wide handler in setupapi.spec.
pub use self::SetupCommitFileQueueW as SetupCommitFileQueue;

const FILEOP_NEWPATH: u32 = 4;
const ERROR_CANCELLED: u32 = 1223;
const MEDIA_FLAGS: u32 = 0x400 | 0x800 | 0x4000 | 0x8000;

#[repr(C)]
struct Media<T> {
    reserved: *const T,
    tag: *const T,
    description: *const T,
    path: *const T,
    file: *const T,
    flags: u32,
}
const _: () = assert!(std::mem::size_of::<Media<u16>>() == 48);

struct Callback {
    address: usize,
    context: LPVOID,
    modified: std::cell::Cell<bool>,
    flags: u32,
}

fn media_parts(source: &str) -> (&str, &str) {
    let Some(separator) = source.rfind(['\\', '/']) else {
        return ("", source);
    };
    // The separator in a drive root is significant: C: by itself names the
    // current directory on C: and would redirect media lookup.
    let drive_root = separator == 2 && source.as_bytes()[1] == b':';
    let end = if separator == 0 || drive_root {
        separator + 1
    } else {
        separator
    };
    (&source[..end], &source[separator + 1..])
}

impl Callback {
    unsafe fn send(&self, message: u32, first: usize, second: usize) -> u32 {
        if self.address == 0 {
            return FILEOP_DOIT;
        }
        crate::call_guest8(
            self.address,
            self.context as u64,
            message as u64,
            first as u64,
            second as u64,
            0,
            0,
            0,
            0,
        ) as u32
    }

    unsafe fn action(&self, message: u32, first: usize, second: usize) -> Result<u32, u32> {
        set_err(0);
        let value = self.send(message, first, second);
        if value == FILEOP_ABORT {
            let error = match last_error() {
                0 => ERROR_CANCELLED,
                code => code,
            };
            return Err(error);
        }
        Ok(value)
    }

    // The initial media request precedes STARTCOPY. A caller may redirect
    // to another source path or skip the file without a STARTCOPY event.
    unsafe fn media<T: Unit + PartialEq>(&self, entry: &CopyOp) -> Result<Option<String>, u32> {
        let (directory, filename) = media_parts(&entry.source);
        let path = callback_string::<T>(directory);
        let name = callback_string::<T>(filename);
        let description = entry.description.as_deref().map(callback_string::<T>);
        let tag = entry.tagfile.as_deref().map(callback_string::<T>);
        let media = Media {
            reserved: null(),
            tag: tag.as_ref().map_or(null(), |v| v.as_ptr()),
            description: description.as_ref().map_or(null(), |v| v.as_ptr()),
            path: path.as_ptr(),
            file: name.as_ptr(),
            flags: entry.style & MEDIA_FLAGS,
        };
        let mut replacement = [T::default(); 260];
        match self.action(
            NEEDMEDIA,
            std::ptr::addr_of!(media) as usize,
            replacement.as_mut_ptr() as usize,
        )? {
            FILEOP_SKIP => Ok(None),
            FILEOP_DOIT => Ok(Some(entry.source.clone())),
            FILEOP_NEWPATH => {
                if !replacement.contains(&T::default()) {
                    return Err(err::ERROR_INSUFFICIENT_BUFFER);
                }
                let root = required(replacement.as_ptr())?;
                Ok(Some(combine(&root, filename)))
            }
            _ => Err(ERROR_INVALID_PARAMETER),
        }
    }

    unsafe fn apply<T: Unit>(
        &self,
        op: u32,
        source: &str,
        target: &str,
        copy: Option<&CopyOp>,
    ) -> Result<bool, u32> {
        use super::super::{inf::store::mapped, staged::target_path};
        use crate::kernel32::file::{DeleteFileW, MoveFileW};
        use crate::strings::to_wide_z;
        let target = crate::path::absolute(target);
        if op == FILEOP_DELETE {
            let file = mapped(&target)?;
            if !file.is_file() {
                return Err(err::ERROR_ACCESS_DENIED);
            }
            if DeleteFileW(to_wide_z(&target).as_ptr()) == FALSE {
                return Err(last_error());
            }
            return Ok(true);
        }
        if op == FILEOP_RENAME {
            let source = crate::path::absolute(source);
            if !mapped(&source)?.is_file() {
                return Err(err::ERROR_ACCESS_DENIED);
            }
            target_path(&target)?;
            if MoveFileW(to_wide_z(&source).as_ptr(), to_wide_z(&target).as_ptr()) == FALSE {
                return Err(last_error());
            }
            return Ok(true);
        }
        let entry = copy.ok_or(ERROR_INVALID_PARAMETER)?;
        if self.flags & 2 != 0 {
            return Err(err::ERROR_NOT_SUPPORTED);
        }
        let mut redirected = entry.clone();
        redirected.source = source.to_owned();
        install::perform::<T>(&redirected, self.address, self.context, &mut false)
    }

    unsafe fn file<T: Unit + PartialEq>(
        &self,
        op: u32,
        original: &str,
        dest: &str,
        copy: Option<&CopyOp>,
    ) -> Result<(), u32> {
        let mut input = original.to_owned();
        let target = callback_string::<T>(dest);
        let (start, end, failed) = match op {
            FILEOP_DELETE => (STARTDELETE, ENDDELETE, DELETEERROR),
            FILEOP_RENAME => (STARTRENAME, ENDRENAME, RENAMEERROR),
            _ => (STARTCOPY, ENDCOPY, COPYERROR),
        };
        let mut first = true;
        for _ in 0..32 {
            let source = callback_string::<T>(&input);
            let mut paths = FilePaths {
                source: source.as_ptr(),
                target: target.as_ptr(),
                error: 0,
                flags: 0,
            };
            let info = std::ptr::addr_of_mut!(paths) as usize;
            if first {
                first = false;
                match self.action(start, info, op as usize)? {
                    FILEOP_SKIP => {
                        if op != FILEOP_COPY {
                            self.send(end, info, 0);
                        }
                        return Ok(());
                    }
                    FILEOP_DOIT => {}
                    _ => return Err(ERROR_INVALID_PARAMETER),
                }
            }
            // An unmounted destination cannot host a guest file queue.
            if crate::path::to_host(dest).is_none() {
                return Err(err::ERROR_NOT_SUPPORTED);
            }
            let error = match self.apply::<T>(op, &input, dest, copy) {
                Ok(changed) => {
                    if changed {
                        self.modified.set(true)
                    }
                    self.send(end, info, 0);
                    return Ok(());
                }
                Err(e) => e,
            };
            if self.address == 0 {
                return Err(error);
            }
            paths.error = error;
            let info = std::ptr::addr_of_mut!(paths) as usize;
            let mut replacement = [T::default(); 260];
            let second = if op == FILEOP_COPY {
                replacement.as_mut_ptr() as usize
            } else {
                0
            };
            let response = self.action(failed, info, second)?;
            // Callback receives the address of this initialized structure.
            // Retain its storage through notification and any END event.
            match response {
                FILEOP_SKIP => {
                    if copy.is_some_and(|c| c.style & 0x400 != 0) {
                        return Err(error);
                    }
                    self.send(end, info, 0);
                    return Ok(());
                }
                FILEOP_DOIT => continue,
                FILEOP_NEWPATH if op == FILEOP_COPY => {
                    if !replacement.contains(&T::default()) {
                        return Err(err::ERROR_INSUFFICIENT_BUFFER);
                    }
                    let directory = required(replacement.as_ptr())?;
                    input = combine(&directory, media_parts(original).1);
                }
                _ => return Err(ERROR_INVALID_PARAMETER),
            }
        }
        // Bound retry loops from a noninteractive callback returning RETRY forever.
        Err(1237) // ERROR_RETRY
    }

    unsafe fn process<T: Unit + PartialEq>(&self, queue: &Queue) -> Result<(), u32> {
        for (op, count) in [
            (FILEOP_DELETE, queue.deletes.len()),
            (FILEOP_RENAME, queue.renames.len()),
            (FILEOP_COPY, queue.copies.len()),
        ] {
            if count == 0 {
                continue;
            }
            self.action(STARTSUBQUEUE, op as usize, count)?;
            match op {
                FILEOP_DELETE => {
                    for target in &queue.deletes {
                        self.file::<T>(op, "", target, None)?;
                    }
                }
                FILEOP_RENAME => {
                    for pair in &queue.renames {
                        self.file::<T>(op, &pair.0, &pair.1, None)?;
                    }
                }
                _ => {
                    for copy in &queue.copies {
                        if let Some(source) = self.media::<T>(copy)? {
                            self.file::<T>(op, &source, &copy.target, Some(copy))?;
                        }
                    }
                }
            }
            self.send(ENDSUBQUEUE, op as usize, 0);
        }
        Ok(())
    }

    unsafe fn dispatch<T: Unit + PartialEq>(&self, owner: HWND, queue: &Queue) -> Result<(), u32> {
        if queue.deletes.is_empty() && queue.renames.is_empty() && queue.copies.is_empty() {
            return Ok(());
        }
        self.action(STARTQUEUE, owner as usize, 0)?;
        let status = self.process::<T>(queue);
        // Preserve a callback's abort error even when ENDQUEUE changes it.
        self.send(ENDQUEUE, status.is_ok() as usize, 0);
        status
    }
}

unsafe fn commit<T: Unit + PartialEq>(
    owner: HWND,
    handle: HANDLE,
    address: usize,
    context: LPVOID,
) -> Result<(), u32> {
    // Retain the entries, not the mutex, across all guest calls. A callback
    // can inspect its queue but cannot recursively commit or replace it.
    let queue = update_queue(handle, |queue| {
        queue.state = QueueState::Processing;
        queue.clone()
    })?;
    let callback = Callback {
        address,
        context,
        modified: std::cell::Cell::new(false),
        flags: queue.flags,
    };
    let status = callback.dispatch::<T>(owner, &queue);
    with_queue(handle, |queue| {
        if callback.modified.get() {
            queue.flags |= 4;
        }
        queue.state = if status.is_ok() {
            QueueState::Finished
        } else {
            QueueState::Building
        };
    })?;
    status
}

pub unsafe extern "win64" fn SetupCommitFileQueueA(
    owner: HWND,
    queue: HANDLE,
    callback: usize,
    context: LPVOID,
) -> BOOL {
    result(commit::<u8>(owner, queue, callback, context))
}

pub unsafe extern "win64" fn SetupCommitFileQueueW(
    owner: HWND,
    queue: HANDLE,
    callback: usize,
    context: LPVOID,
) -> BOOL {
    result(commit::<u16>(owner, queue, callback, context))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::setupapi::cfgmgr::copy_units;

    const OWNER: usize = 0x1_0000_1234;
    const CALLBACK_ERROR: u32 = 0x1234;

    #[derive(Clone, Copy)]
    struct Trace {
        queue: HANDLE,
        events: [u32; 16],
        len: usize,
        valid: bool,
        at: u32,
        response: u32,
        end_status: usize,
    }

    impl Trace {
        fn new(queue: HANDLE, at: u32, response: u32) -> Self {
            Self {
                queue,
                events: [0; 16],
                len: 0,
                valid: true,
                at,
                response,
                end_status: usize::MAX,
            }
        }

        unsafe fn run(&mut self, wide: bool) -> BOOL {
            let state = std::ptr::from_mut(self).cast();
            if wide {
                SetupCommitFileQueue(
                    OWNER as HWND,
                    self.queue,
                    callback_w as *const () as usize,
                    state,
                )
            } else {
                SetupCommitFileQueueA(
                    OWNER as HWND,
                    self.queue,
                    callback_a as *const () as usize,
                    state,
                )
            }
        }
    }

    unsafe fn inspect<T: Unit>(ctx: u64, event: u32, p1: usize, p2: usize) -> u64 {
        let ptr = ctx as *mut Trace;
        let mut trace = ptr.read_unaligned();
        if trace.len == trace.events.len() {
            return 0;
        }
        trace.events[trace.len] = event;
        trace.len += 1;
        let mut reply = FILEOP_DOIT;
        match event {
            STARTQUEUE => {
                let mut count = 0;
                trace.valid &= p1 == OWNER
                    && p2 == 0
                    && SetupGetFileQueueCount(trace.queue, FILEOP_COPY, &mut count) == TRUE
                    && count == 1
                    && SetupCommitFileQueueA(NULL, trace.queue, 0, NULL) == FALSE
                    && last_error() == ERROR_FILEQUEUE_LOCKED
                    && SetupCloseFileQueue(trace.queue) == FALSE
                    && last_error() == ERROR_FILEQUEUE_LOCKED;
            }
            STARTSUBQUEUE => trace.valid &= p2 == 1,
            ENDSUBQUEUE => trace.valid &= p2 == 0,
            STARTDELETE | STARTRENAME | STARTCOPY => {
                let paths = (p1 as *const FilePaths<T>).read_unaligned();
                let (source, target, op) = match event {
                    STARTDELETE => ("", r"Q:\dst\old.bin", FILEOP_DELETE),
                    STARTRENAME => (r"Q:\dst\before", r"Q:\dst\after", FILEOP_RENAME),
                    _ => {
                        let redirected = trace.at == NEEDMEDIA && trace.response == FILEOP_NEWPATH;
                        (
                            if redirected {
                                r"S:\other\p.dat"
                            } else {
                                r"R:\pkg\p.dat"
                            },
                            r"Q:\dst\out.bin",
                            FILEOP_COPY,
                        )
                    }
                };
                trace.valid &= T::input(paths.source).as_deref() == Some(source)
                    && T::input(paths.target).as_deref() == Some(target)
                    && paths.error == 0
                    && paths.flags == 0
                    && p2 == op as usize;
                reply = FILEOP_SKIP;
            }
            ENDDELETE | ENDRENAME => trace.valid &= p2 == 0,
            NEEDMEDIA => {
                let media = (p1 as *const Media<T>).read_unaligned();
                trace.valid &= media.reserved.is_null()
                    && T::input(media.path).as_deref() == Some(r"R:\pkg")
                    && T::input(media.file).as_deref() == Some("p.dat")
                    && T::input(media.description).as_deref() == Some("Media")
                    && T::input(media.tag).as_deref() == Some("disk.tag")
                    && media.flags == 0x4000
                    && T::input(p2 as *const T).as_deref() == Some("");
                if trace.at == event && trace.response == FILEOP_NEWPATH {
                    let mut path = T::encode(r"S:\other");
                    path.push(T::default());
                    copy_units(p2 as *mut T, &path);
                }
            }
            ENDQUEUE => {
                trace.end_status = p1;
                set_err(9000); // Cannot overwrite an earlier callback's error.
            }
            _ => trace.valid = false,
        }
        if event == trace.at {
            reply = trace.response;
            if reply == FILEOP_ABORT {
                set_err(CALLBACK_ERROR);
            }
        }
        ptr.write_unaligned(trace);
        reply as u64
    }

    unsafe extern "win64" fn callback_a(
        ctx: u64,
        event: u64,
        first: u64,
        second: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        inspect::<u8>(ctx, event as u32, first as usize, second as usize)
    }

    unsafe extern "win64" fn callback_w(
        ctx: u64,
        event: u64,
        first: u64,
        second: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        inspect::<u16>(ctx, event as u32, first as usize, second as usize)
    }

    unsafe fn staged() -> HANDLE {
        let queue = SetupOpenFileQueue();
        let dir = b"Q:\\dst\0".as_ptr();
        assert_eq!(
            SetupQueueCopyA(
                queue,
                b"R:\0".as_ptr(),
                b"pkg\0".as_ptr(),
                b"p.dat\0".as_ptr(),
                b"Media\0".as_ptr(),
                b"disk.tag\0".as_ptr(),
                dir,
                b"out.bin\0".as_ptr(),
                0x4080
            ),
            TRUE
        );
        assert_eq!(
            SetupQueueRenameA(
                queue,
                dir,
                b"before\0".as_ptr(),
                null(),
                b"after\0".as_ptr()
            ),
            TRUE
        );
        assert_eq!(SetupQueueDeleteA(queue, dir, b"old.bin\0".as_ptr()), TRUE);
        queue
    }

    #[test]
    fn media_directories_keep_root_separators() {
        assert_eq!(media_parts(r"R:\p.dat"), (r"R:\", "p.dat"));
        assert_eq!(media_parts(r"\p.dat"), (r"\", "p.dat"));
        assert_eq!(media_parts(r"\\s\share\p.dat"), (r"\\s\share", "p.dat"));
        assert_eq!(media_parts("p.dat"), ("", "p.dat"));
    }

    #[test]
    fn explicit_skips_follow_subqueue_order_and_the_wide_forward() {
        unsafe {
            let queue = staged();
            let mut trace = Trace::new(queue, NEEDMEDIA, FILEOP_NEWPATH);
            assert_eq!(trace.run(true), TRUE);
            assert!(trace.valid);
            assert_eq!(trace.end_status, 1);
            assert_eq!(
                &trace.events[..trace.len],
                &[
                    STARTQUEUE,
                    STARTSUBQUEUE,
                    STARTDELETE,
                    ENDDELETE,
                    ENDSUBQUEUE,
                    STARTSUBQUEUE,
                    STARTRENAME,
                    ENDRENAME,
                    ENDSUBQUEUE,
                    STARTSUBQUEUE,
                    NEEDMEDIA,
                    STARTCOPY,
                    ENDSUBQUEUE,
                    ENDQUEUE,
                ]
            );
            assert_eq!(SetupCommitFileQueueW(NULL, queue, 0, NULL), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_HANDLE);
            assert_eq!(SetupQueueDeleteA(queue, b"x\0".as_ptr(), null()), FALSE);
            assert_eq!(SetupCloseFileQueue(queue), TRUE);

            let queue = staged();
            let mut skipped = Trace::new(queue, NEEDMEDIA, FILEOP_SKIP);
            assert_eq!(skipped.run(false), TRUE);
            assert!(skipped.valid && !skipped.events.contains(&STARTCOPY));
            assert_eq!(SetupCloseFileQueue(queue), TRUE);
        }
        let target = SetupCommitFileQueueW as *const ();
        assert_eq!(
            crate::lookup("setupapi.dll", "SetupCommitFileQueue"),
            Some(target)
        );
        assert_eq!(
            crate::lookup("setupapi.dll", "SetupCommitFileQueueW"),
            Some(target)
        );
        assert_eq!(
            crate::lookup("setupapi.dll", "SetupCommitFileQueueA"),
            Some(SetupCommitFileQueueA as *const ())
        );
    }

    unsafe extern "win64" fn invalid_media_path(
        context: u64,
        event: u64,
        _: u64,
        second: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        match event as u32 {
            STARTDELETE | STARTRENAME => FILEOP_SKIP as u64,
            NEEDMEDIA => {
                // Fill all MAX_PATH bytes, deliberately omitting the terminator.
                (second as *mut u8).write_bytes(b'x', 260);
                FILEOP_NEWPATH as u64
            }
            STARTCOPY => {
                (context as *mut u8).write_unaligned(1);
                FILEOP_ABORT as u64
            }
            _ => FILEOP_DOIT as u64,
        }
    }

    #[test]
    fn an_unterminated_media_redirect_fails_before_starting_a_copy() {
        unsafe {
            let queue = staged();
            let mut reached_copy = 0u8;
            let callback = invalid_media_path as *const () as usize;
            assert_eq!(
                SetupCommitFileQueueA(
                    NULL,
                    queue,
                    callback,
                    std::ptr::from_mut(&mut reached_copy).cast()
                ),
                FALSE
            );
            assert_eq!(last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(reached_copy, 0);
            assert_eq!(SetupCloseFileQueue(queue), TRUE);
        }
    }

    #[test]
    fn cancelled_and_unsupported_commits_do_not_report_completed_operations() {
        unsafe {
            let empty = SetupOpenFileQueue();
            assert_eq!(SetupCommitFileQueueA(NULL, empty, 0, NULL), TRUE);
            assert_eq!(SetupCloseFileQueue(empty), TRUE);
            let queue = staged();
            for event in [
                STARTQUEUE,
                STARTSUBQUEUE,
                STARTDELETE,
                STARTRENAME,
                NEEDMEDIA,
                STARTCOPY,
            ] {
                let mut trace = Trace::new(queue, event, FILEOP_ABORT);
                assert_eq!(trace.run(false), FALSE);
                assert_eq!(last_error(), CALLBACK_ERROR);
                assert!(trace.valid);
                if event == STARTQUEUE {
                    assert_eq!(trace.len, 1);
                } else {
                    assert_eq!(
                        (trace.events[trace.len - 1], trace.end_status),
                        (ENDQUEUE, 0)
                    );
                }
            }
            for event in [STARTDELETE, STARTRENAME, STARTCOPY] {
                let mut trace = Trace::new(queue, event, FILEOP_DOIT);
                assert_eq!(trace.run(true), FALSE);
                assert_eq!(last_error(), err::ERROR_NOT_SUPPORTED);
                assert!(trace.valid);
                assert_eq!(&trace.events[trace.len - 2..trace.len], &[event, ENDQUEUE]);
                assert_eq!(trace.end_status, 0);
            }
            assert_eq!(SetupCommitFileQueueA(NULL, queue, 0, NULL), FALSE);
            assert_eq!(last_error(), err::ERROR_NOT_SUPPORTED);
            // No refused operation consumed an entry or reported completion.
            let mut retry = Trace::new(queue, NEEDMEDIA, FILEOP_SKIP);
            assert_eq!(retry.run(false), TRUE);
            assert!(retry.valid);
            assert_eq!(retry.end_status, 1);
            assert_eq!(SetupCloseFileQueue(queue), TRUE);
        }
    }
}
