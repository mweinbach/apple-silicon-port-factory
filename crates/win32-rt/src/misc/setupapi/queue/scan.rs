//! Queue scans and presence-based pruning. Adapted from Wine 12.0-rc2
//! dlls/setupapi/queue.c (Copyright 2002 Alexandre Julliard for CodeWeavers)
//! and Microsoft Learn's SetupScanFileQueueW and SPFILENOTIFY_QUEUESCAN_EX.
//! SPDX-License-Identifier: LGPL-2.1-or-later
use super::*;
use crate::kernel32::file::{
    GetFileAttributesW, FILE_ATTRIBUTE_DIRECTORY, INVALID_FILE_ATTRIBUTES,
};
use crate::strings::to_wide_z;
use std::collections::HashSet;

const PRESENCE: u32 = 1;
const VALIDITY: u32 = 2;
const CALLBACK: u32 = 4;
const CALLBACK_EX: u32 = 8;
const INFORM_USER: u32 = 0x10;
const PRUNE_COPY: u32 = 0x20;
const SIGNER_INFO: u32 = 0x40;
const PRUNE_DELREN: u32 = 0x80;
const SPFILENOTIFY_QUEUESCAN: u32 = 0x0f;
const SPFILENOTIFY_QUEUESCAN_EX: u32 = 0x18;
const SP_COPY_FORCE_IN_USE: u32 = 0x200;
const SP_COPY_NOPRUNE: u32 = 0x10_0000;

unsafe fn notify<T: Unit>(
    callback: usize,
    context: LPVOID,
    flags: u32,
    copy: &CopyOp,
    present: bool,
) -> u32 {
    let target = callback_string::<T>(&copy.target);
    let source = callback_string::<T>(&copy.source);
    let delayed = present && copy.style & SP_COPY_FORCE_IN_USE != 0;
    let paths = FilePaths {
        target: target.as_ptr(),
        source: source.as_ptr(),
        // An EX scan asks for a signing error. Never claim that an existing
        // file passed verification. The presence-only form omits this check.
        error: if flags & PRESENCE != 0 {
            0
        } else if !present {
            err::ERROR_FILE_NOT_FOUND
        } else {
            err::ERROR_NOT_SUPPORTED
        },
        flags: 0,
    };
    let (event, parameter, second) = if flags & CALLBACK != 0 {
        (
            SPFILENOTIFY_QUEUESCAN,
            target.as_ptr() as usize,
            delayed as u64,
        )
    } else {
        (
            SPFILENOTIFY_QUEUESCAN_EX,
            std::ptr::from_ref(&paths) as usize,
            0,
        )
    };
    crate::call_guest8(
        callback,
        context as u64,
        event as u64,
        parameter as u64,
        second,
        0,
        0,
        0,
        0,
    ) as u32
}

fn key(path: &str) -> String {
    crate::path::absolute(path).to_uppercase()
}

fn prune(handle: HANDLE, flags: u32, snapshot: &Queue, present: &[bool]) -> Result<bool, u32> {
    let targets: HashSet<_> = snapshot
        .copies
        .iter()
        .zip(present)
        .filter(|(_, ready)| **ready)
        .map(|(copy, _)| key(&copy.target))
        .collect();
    let mut conflicts = HashSet::new();
    let mut discard_deletes = HashSet::new();
    let mut discard_renames = HashSet::new();
    for delete in &snapshot.deletes {
        let name = key(delete);
        if targets.contains(&name) {
            discard_deletes.insert(Arc::as_ptr(delete));
            conflicts.insert(name);
        }
    }
    for rename in &snapshot.renames {
        for name in [&rename.0, &rename.1] {
            let name = key(name);
            if targets.contains(&name) {
                discard_renames.insert(Arc::as_ptr(rename));
                conflicts.insert(name);
            }
        }
    }
    let mut discard_copies = HashSet::new();
    if flags & PRUNE_COPY != 0 {
        for (copy, ready) in snapshot.copies.iter().zip(present) {
            if *ready
                && copy.style & SP_COPY_NOPRUNE == 0
                && (flags & PRUNE_DELREN != 0 || !conflicts.contains(&key(&copy.target)))
            {
                discard_copies.insert(Arc::as_ptr(copy));
            }
        }
    }
    // Match snapshot entries by identity. Appending a same-name operation
    // from inside a guest callback must never cause that new entry to vanish.
    // SetupScanFileQueue is valid before and after a commit. Pruning a
    // finished snapshot must neither reopen the queue nor allow a second
    // commit. A commit in progress still owns its operation list.
    with_queue(handle, |q| {
        if q.state == QueueState::Processing {
            return Err(ERROR_FILEQUEUE_LOCKED);
        }
        if flags & PRUNE_DELREN != 0 {
            q.deletes
                .retain(|d| !discard_deletes.contains(&Arc::as_ptr(d)));
            q.renames
                .retain(|r| !discard_renames.contains(&Arc::as_ptr(r)));
        }
        q.copies
            .retain(|c| !discard_copies.contains(&Arc::as_ptr(c)));
        Ok(!q.renames.is_empty() || !q.deletes.is_empty())
    })?
}

unsafe fn scan<T: Unit>(
    handle: HANDLE,
    flags: u32,
    callback: usize,
    context: LPVOID,
    out: *mut u32,
) -> BOOL {
    let snapshot = match with_queue(handle, |q| q.clone()) {
        Ok(queue) => queue,
        Err(code) => return result(Err(code)),
    };
    let callbacks = flags & (CALLBACK | CALLBACK_EX | SIGNER_INFO) != 0;
    let pruning = flags & (PRUNE_COPY | PRUNE_DELREN) != 0;
    if !out.is_null() {
        out.write_unaligned(0);
    }
    if flags & !0xff != 0
        || flags & (PRESENCE | VALIDITY | CALLBACK | CALLBACK_EX | SIGNER_INFO) == 0
        || (pruning && (flags & INFORM_USER != 0 || flags & (PRESENCE | VALIDITY) == 0))
        || (callbacks && callback == 0)
    {
        return result(Err(ERROR_INVALID_PARAMETER));
    }
    if pruning && snapshot.state == QueueState::Processing {
        return result(Err(ERROR_FILEQUEUE_LOCKED));
    }
    if flags & (VALIDITY | SIGNER_INFO) != 0 {
        log::warn!("SetupScanFileQueue cannot verify target signatures (flags={flags:#x})");
        return result(Err(err::ERROR_NOT_SUPPORTED));
    }
    let mut warned_signature = false;
    let mut present = Vec::with_capacity(snapshot.copies.len());
    for copy in &snapshot.copies {
        let inspect =
            flags & (PRESENCE | CALLBACK_EX) != 0 || copy.style & SP_COPY_FORCE_IN_USE != 0;
        let exists = inspect && {
            let attributes = GetFileAttributesW(to_wide_z(&copy.target).as_ptr());
            attributes != INVALID_FILE_ATTRIBUTES && attributes & FILE_ATTRIBUTE_DIRECTORY == 0
        };
        present.push(exists);
        if exists && flags & (PRESENCE | CALLBACK | CALLBACK_EX) == CALLBACK_EX && !warned_signature
        {
            log::warn!("SetupScanFileQueue reports ERROR_NOT_SUPPORTED for unchecked target signatures in QUEUESCAN_EX");
            warned_signature = true;
        }
        if callbacks {
            let code = notify::<T>(callback, context, flags, copy, exists);
            if code != 0 {
                if !out.is_null() {
                    out.write_unaligned(code);
                }
                return FALSE;
            }
        }
    }
    let passed = present.iter().all(|&ready| ready);
    // SPQ_SCAN_INFORM_USER only asks for confirmation when all copies
    // passed the requested check. A missing target needs no user decision.
    if flags & (PRESENCE | INFORM_USER) == (PRESENCE | INFORM_USER) && passed && !present.is_empty()
    {
        log::warn!(
            "SetupScanFileQueue cannot display a replacement prompt for {} existing targets",
            present.len()
        );
        return result(Err(err::ERROR_NOT_SUPPORTED));
    }
    let has_other = if pruning {
        match prune(handle, flags, &snapshot, &present) {
            Ok(remaining) => remaining,
            Err(code) => return result(Err(code)),
        }
    } else {
        !snapshot.deletes.is_empty() || !snapshot.renames.is_empty()
    };
    if !out.is_null() && !callbacks && passed {
        out.write_unaligned(if has_other { 2 } else { 1 });
    }
    result(Ok(()))
}

pub unsafe extern "win64" fn SetupScanFileQueueA(
    queue: HANDLE,
    flags: u32,
    _owner: HWND,
    callback: usize,
    context: LPVOID,
    out: *mut u32,
) -> BOOL {
    scan::<u8>(queue, flags, callback, context, out)
}
pub use self::SetupScanFileQueueA as SetupScanFileQueue;

pub unsafe extern "win64" fn SetupScanFileQueueW(
    queue: HANDLE,
    flags: u32,
    _owner: HWND,
    callback: usize,
    context: LPVOID,
    out: *mut u32,
) -> BOOL {
    scan::<u16>(queue, flags, callback, context, out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::{from_ansi, from_wide};
    use std::ptr::null;

    #[derive(Clone, Copy)]
    struct Observed {
        queue: HANDLE,
        calls: u32,
        valid: bool,
        stop: u32,
    }

    unsafe extern "win64" fn inspect(
        ctx: u64,
        event: u64,
        p1: u64,
        p2: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        let ptr = ctx as *mut Observed;
        let mut got = ptr.read_unaligned();
        got.calls += 1;
        let mut count = 0;
        got.valid &=
            SetupGetFileQueueCount(got.queue, FILEOP_COPY, &mut count) == TRUE && count > 0;
        got.valid &= match event as u32 {
            SPFILENOTIFY_QUEUESCAN => from_ansi(p1 as LPCSTR) == r"T:\out\new.bin" && p2 == 0,
            SPFILENOTIFY_QUEUESCAN_EX => {
                let paths = (p1 as *const FilePaths<u16>).read_unaligned();
                from_wide(paths.target) == r"T:\out\new.bin"
                    && from_wide(paths.source) == r"M:\src\sub\old.bin"
                    && paths.error == err::ERROR_FILE_NOT_FOUND
                    && paths.flags == 0
            }
            _ => false,
        };
        ptr.write_unaligned(got);
        got.stop as u64
    }

    #[test]
    fn scans_release_locks_for_callbacks_and_propagate_stop_results() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let _mount = crate::path::tests::scoped_mount_for_test(r"T:\out", root);
        unsafe {
            let h = SetupOpenFileQueue();
            for _ in 0..2 {
                assert_eq!(
                    SetupQueueCopyA(
                        h,
                        b"M:\\src\\\0".as_ptr(),
                        b"\\sub\0".as_ptr(),
                        b"old.bin\0".as_ptr(),
                        null(),
                        null(),
                        b"T:\\out\0".as_ptr(),
                        b"new.bin\0".as_ptr(),
                        0
                    ),
                    TRUE
                );
            }
            let mut seen = Observed {
                queue: h,
                calls: 0,
                valid: true,
                stop: 0,
            };
            let ctx = std::ptr::from_mut(&mut seen).cast();
            let mut bytes = [0x7fu8; 6];
            let out = bytes.as_mut_ptr().add(1).cast::<u32>();
            let cb = inspect as *const () as usize;
            assert_eq!(
                SetupScanFileQueueW(h, CALLBACK_EX, NULL, cb, ctx, out),
                TRUE
            );
            assert_eq!((seen.valid, seen.calls, out.read_unaligned()), (true, 2, 0));
            seen.stop = 123;
            assert_eq!(SetupScanFileQueueA(h, CALLBACK, NULL, cb, ctx, out), FALSE);
            assert_eq!((seen.valid, seen.calls), (true, 3));
            assert_eq!(bytes, [0x7f, 123, 0, 0, 0, 0x7f]);
            assert_eq!(SetupScanFileQueueA(h, CALLBACK, NULL, 0, ctx, out), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(SetupScanFileQueueW(h, VALIDITY, NULL, 0, NULL, out), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
            assert_eq!(out.read_unaligned(), 0);
            assert_eq!(
                SetupScanFileQueueW(h, SIGNER_INFO, NULL, cb, ctx, out),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
            assert_eq!((seen.calls, out.read_unaligned()), (3, 0));
            assert_eq!(SetupCloseFileQueue(h), TRUE);
        }
    }

    unsafe extern "win64" fn record_signature_status(
        result: u64,
        event: u64,
        paths: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        if event != SPFILENOTIFY_QUEUESCAN_EX as u64 {
            return 1;
        }
        let info = (paths as *const FilePaths<u16>).read_unaligned();
        (result as *mut u32).write_unaligned(info.error);
        0
    }

    #[test]
    fn an_existing_target_is_not_evidence_of_a_verified_signature() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let _mount = crate::path::tests::scoped_mount_for_test(r"Q:\ScanSetup", root);
        unsafe {
            let queue = SetupOpenFileQueue();
            assert_eq!(
                SetupQueueCopyA(
                    queue,
                    null(),
                    null(),
                    b"Cargo.toml\0".as_ptr(),
                    null(),
                    null(),
                    b"Q:\\ScanSetup\0".as_ptr(),
                    null(),
                    0
                ),
                TRUE
            );
            for (flags, expected) in [
                (CALLBACK_EX, err::ERROR_NOT_SUPPORTED),
                (CALLBACK_EX | PRESENCE, 0),
            ] {
                let mut status = u32::MAX;
                let mut output = [0xabu8; 6];
                let signature = output.as_mut_ptr().add(1).cast::<u32>();
                assert_eq!(
                    SetupScanFileQueueW(
                        queue,
                        flags,
                        NULL,
                        record_signature_status as *const () as usize,
                        signature.cast(),
                        &mut status
                    ),
                    TRUE
                );
                assert_eq!((status, signature.read_unaligned()), (0, expected));
                assert_eq!((output[0], output[5]), (0xab, 0xab));
            }
            assert_eq!(SetupCloseFileQueue(queue), TRUE);
        }
    }

    unsafe extern "win64" fn append_same_target(
        queue: u64,
        event: u64,
        target: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        if event != SPFILENOTIFY_QUEUESCAN as u64
            || from_ansi(target as LPCSTR) != r"Q:\ScanSetup\Cargo.toml"
        {
            return 1;
        }
        let added = SetupQueueCopyA(
            queue as HANDLE,
            null(),
            null(),
            b"second\0".as_ptr(),
            null(),
            null(),
            b"Q:\\ScanSetup\0".as_ptr(),
            b"Cargo.toml\0".as_ptr(),
            0,
        );
        (added == FALSE) as u64
    }

    #[test]
    fn presence_pruning_keeps_same_name_entries_added_by_callbacks() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let _mount = crate::path::tests::scoped_mount_for_test(r"Q:\ScanSetup", root);
        unsafe {
            let queue = SetupOpenFileQueue();
            assert_eq!(
                SetupQueueCopyA(
                    queue,
                    null(),
                    null(),
                    b"first\0".as_ptr(),
                    null(),
                    null(),
                    b"Q:\\ScanSetup\0".as_ptr(),
                    b"Cargo.toml\0".as_ptr(),
                    0
                ),
                TRUE
            );
            let mut status = u32::MAX;
            assert_eq!(
                SetupScanFileQueueA(
                    queue,
                    PRESENCE | PRUNE_COPY | CALLBACK,
                    NULL,
                    append_same_target as *const () as usize,
                    queue,
                    &mut status
                ),
                TRUE
            );
            assert_eq!(status, 0);
            let copies = with_queue(queue, |q| q.copies.clone()).unwrap();
            assert_eq!(copies.len(), 1);
            assert_eq!(copies[0].source, "second");
            assert_eq!(SetupCloseFileQueue(queue), TRUE);
        }
    }

    unsafe extern "win64" fn skip_media(
        _: u64,
        event: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        if event == NEEDMEDIA as u64 {
            FILEOP_SKIP as u64
        } else {
            FILEOP_DOIT as u64
        }
    }

    #[test]
    fn a_postcommit_scan_can_prune_without_reopening_the_queue() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let _mount = crate::path::tests::scoped_mount_for_test(r"Q:\ScanSetup", root);
        unsafe {
            let h = SetupOpenFileQueue();
            let dst = b"Q:\\ScanSetup\0".as_ptr();
            let file = b"Cargo.toml\0".as_ptr();
            let mut status = 9;
            assert_eq!(
                SetupQueueCopyA(h, null(), null(), file, null(), null(), dst, null(), 0),
                TRUE
            );
            let callback = skip_media as *const () as usize;
            assert_eq!(SetupCommitFileQueueA(NULL, h, callback, NULL), TRUE);
            assert_eq!(
                SetupScanFileQueueA(h, PRESENCE | PRUNE_COPY, NULL, 0, NULL, &mut status),
                TRUE
            );
            assert_eq!(status, 1);
            assert_eq!(SetupGetFileQueueCount(h, FILEOP_COPY, &mut status), TRUE);
            assert_eq!(status, 0);
            assert_eq!(SetupCommitFileQueueA(NULL, h, callback, NULL), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_HANDLE);
            assert_eq!(SetupCloseFileQueue(h), TRUE);
        }
    }

    #[test]
    fn presence_scan_prunes_only_known_copies_and_never_modifies_the_target() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let _mount = crate::path::tests::scoped_mount_for_test(r"Q:\ScanSetup", root);
        unsafe {
            let h = SetupOpenFileQueue();
            let dst = b"Q:\\ScanSetup\0".as_ptr();
            let file = b"Cargo.toml\0".as_ptr();
            let mut status = 9;
            assert_eq!(
                SetupQueueCopyA(h, null(), null(), file, null(), null(), dst, null(), 0),
                TRUE
            );
            assert_eq!(
                SetupScanFileQueueA(h, PRESENCE, NULL, 0, NULL, &mut status),
                TRUE
            );
            assert_eq!(status, 1);
            assert_eq!(
                SetupScanFileQueueA(h, PRESENCE | INFORM_USER, NULL, 0, NULL, &mut status),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
            assert_eq!(status, 0);
            assert_eq!(SetupQueueDeleteA(h, dst, file), TRUE);
            assert_eq!(
                SetupScanFileQueueA(h, PRESENCE, NULL, 0, NULL, &mut status),
                TRUE
            );
            assert_eq!(status, 2);
            let missing = b"file-not-in-the-queue-fixture\0".as_ptr();
            assert_eq!(
                SetupQueueCopyA(h, null(), null(), missing, null(), null(), dst, null(), 0),
                TRUE
            );
            assert_eq!(
                SetupScanFileQueueA(h, PRESENCE | INFORM_USER, NULL, 0, NULL, &mut status),
                TRUE
            );
            assert_eq!(status, 0);
            assert_eq!(
                SetupScanFileQueueA(
                    h,
                    PRESENCE | PRUNE_COPY | PRUNE_DELREN,
                    NULL,
                    0,
                    NULL,
                    &mut status
                ),
                TRUE
            );
            assert_eq!(status, 0);
            assert_eq!(SetupGetFileQueueCount(h, FILEOP_COPY, &mut status), TRUE);
            assert_eq!(status, 1);
            assert_eq!(SetupGetFileQueueCount(h, FILEOP_DELETE, &mut status), TRUE);
            assert_eq!(status, 0);
            assert_eq!(SetupCloseFileQueue(h), TRUE);
            assert!(root.join("Cargo.toml").is_file());
        }
    }
}
