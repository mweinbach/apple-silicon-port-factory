//! SetupAPI file queue construction and inspection. Queue entries are owned
//! snapshots. Enqueuing a delete, rename, or copy never performs the action.
//! Adapted from Wine 12.0-rc2 dlls/setupapi/queue.c and include/setupapi.h.
//! Copyright 2002 Alexandre Julliard for CodeWeavers.
//! Header copyright 2000 James Hatheway and 2007 Juan Lang.
//! SPDX-License-Identifier: LGPL-2.1-or-later
use super::cfgmgr::Unit;
use super::{set_err, ERROR_INVALID_HANDLE, ERROR_INVALID_PARAMETER};
use crate::types::*;
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use super::file_sections::join as combine;
mod paths;
pub use paths::*;

mod install;
pub use install::{SetupInstallFileA,SetupInstallFileW,SetupInstallFileExA,SetupInstallFileExW};

mod prompts;
pub use prompts::*;

mod sections;
pub use sections::*;

mod commit;
pub use commit::*;

mod default;
pub use default::*;

mod scan;
pub use scan::{SetupScanFileQueue, SetupScanFileQueueA, SetupScanFileQueueW};

mod backup;
pub use backup::{SetupGetBackupInformationA, SetupGetBackupInformationW};

const FILEOP_COPY: u32 = 0;
const FILEOP_RENAME: u32 = 1;
const FILEOP_DELETE: u32 = 2;
const SP_COPY_NODECOMP: u32 = 0x10;
const SP_COPY_SOURCE_ABSOLUTE: u32 = 0x40;

const FILEOP_ABORT: u32 = 0;
const FILEOP_DOIT: u32 = 1;
const FILEOP_SKIP: u32 = 2;

const STARTQUEUE: u32 = 1;
const ENDQUEUE: u32 = 2;
const STARTSUBQUEUE: u32 = 3;
const ENDSUBQUEUE: u32 = 4;
const STARTDELETE: u32 = 5;
const ENDDELETE: u32 = 6;
const DELETEERROR: u32 = 7;
const STARTRENAME: u32 = 8;
const ENDRENAME: u32 = 9;
const RENAMEERROR: u32 = 10;
const STARTCOPY: u32 = 11;
const ENDCOPY: u32 = 12;
const COPYERROR: u32 = 13;
const NEEDMEDIA: u32 = 14;

#[repr(C)]
struct FilePaths<T> {
    target: *const T,
    source: *const T,
    error: u32,
    flags: u32,
}
const _: () = assert!(std::mem::size_of::<FilePaths<u16>>() == 24);

fn callback_string<T: Unit>(value: &str) -> Vec<T> {
    let mut units = T::encode(value);
    units.resize((units.len() + 1).max(260), T::default());
    units
}

// SetupAPI's application error from setupapi.h, returned via GetLastError.
const ERROR_FILEQUEUE_LOCKED: u32 = 0xe000_0216;
const ERROR_ARITHMETIC_OVERFLOW: u32 = 534;

#[derive(Clone, Copy, Default, PartialEq)]
enum QueueState {
    #[default]
    Building,
    Processing,
    Finished,
}

#[derive(Clone, Debug)]
struct CopyOp {
    source: String,
    target: String,
    style: u32,
    // Retain the caller's media and security strings with the queue. No
    // borrowed guest pointers survive return from SetupQueueCopyIndirect.
    description: Option<String>,
    tagfile: Option<String>,
    _security: Option<String>,
}

#[derive(Clone, Default)]
struct Queue {
    state: QueueState,
    architecture: Option<&'static str>,
    copies: Vec<Arc<CopyOp>>,
    renames: Vec<Arc<(String, String)>>,
    deletes: Vec<Arc<String>>,
    flags: u32,
    backup_inf: Option<String>,
}

fn queues() -> &'static Mutex<HashMap<usize, Queue>> {
    static QUEUES: OnceLock<Mutex<HashMap<usize, Queue>>> = OnceLock::new();
    QUEUES.get_or_init(Default::default)
}

fn with_queue<T>(handle: HANDLE, f: impl FnOnce(&mut Queue) -> T) -> Result<T, u32> {
    let mut guard = queues().lock().unwrap();
    let queue = guard
        .get_mut(&(handle as usize))
        .ok_or(ERROR_INVALID_HANDLE)?;
    Ok(f(queue))
}

fn update_queue<T>(handle: HANDLE, f: impl FnOnce(&mut Queue) -> T) -> Result<T, u32> {
    with_queue(handle, |queue| match queue.state {
        QueueState::Building => Ok(f(queue)),
        QueueState::Processing => Err(ERROR_FILEQUEUE_LOCKED),
        QueueState::Finished => Err(ERROR_INVALID_HANDLE),
    })?
}

// Reject a stale or busy queue before borrowing caller-owned strings.
// Recheck the state in update_queue when publishing the captured entries.
pub(super) fn check_building(handle: HANDLE) -> Result<(), u32> {
    update_queue(handle, |_| ())
}

fn result(status: Result<(), u32>) -> BOOL {
    set_err(status.err().unwrap_or(0));
    status.is_ok() as BOOL
}

pub unsafe extern "win64" fn SetupOpenFileQueue() -> HANDLE {
    static NEXT: AtomicUsize = AtomicUsize::new(0x4651_0000_0001);
    let handle = NEXT.fetch_add(1, Ordering::Relaxed);
    queues().lock().unwrap().insert(handle, Queue::default());
    handle as HANDLE
}

pub unsafe extern "win64" fn SetupCloseFileQueue(handle: HANDLE) -> BOOL {
    let mut guard = queues().lock().unwrap();
    let address = handle as usize;
    if guard
        .get(&address)
        .is_some_and(|q| q.state == QueueState::Processing)
    {
        return result(Err(ERROR_FILEQUEUE_LOCKED));
    }
    if guard.remove(&address).is_none() {
        return result(Err(ERROR_INVALID_HANDLE));
    }
    TRUE
}

pub unsafe extern "win64" fn SetupGetFileQueueCount(
    handle: HANDLE,
    op: u32,
    out: *mut u32,
) -> BOOL {
    if out.is_null() {
        return result(Err(ERROR_INVALID_PARAMETER));
    }
    let count = with_queue(handle, |q| match op {
        FILEOP_COPY => Some(q.copies.len()),
        FILEOP_RENAME => Some(q.renames.len()),
        FILEOP_DELETE => Some(q.deletes.len()),
        _ => None,
    });
    result(count.and_then(|n| {
        let count = u32::try_from(n.ok_or(ERROR_INVALID_PARAMETER)?)
            .map_err(|_| ERROR_ARITHMETIC_OVERFLOW)?;
        out.write_unaligned(count);
        Ok(())
    }))
}

pub unsafe extern "win64" fn SetupGetFileQueueFlags(handle: HANDLE, out: *mut u32) -> BOOL {
    if out.is_null() {
        return result(Err(ERROR_INVALID_PARAMETER));
    }
    result(with_queue(handle, |q| out.write_unaligned(q.flags)))
}

pub unsafe extern "win64" fn SetupSetFileQueueFlags(handle: HANDLE, mask: u32, flags: u32) -> BOOL {
    result(update_queue(handle, |q| {
        q.flags = (q.flags & !mask) | flags
    }))
}

pub unsafe extern "win64" fn pSetupGetQueueFlags(handle: HANDLE) -> u32 {
    let mut flags = 0;
    SetupGetFileQueueFlags(handle, &mut flags);
    flags
}

pub unsafe extern "win64" fn pSetupSetQueueFlags(handle: HANDLE, flags: u32) -> BOOL {
    SetupSetFileQueueFlags(handle, u32::MAX, flags)
}

unsafe fn required<T: Unit>(text: *const T) -> Result<String, u32> {
    T::input(text)
        .filter(|s| !s.is_empty())
        .ok_or(ERROR_INVALID_PARAMETER)
}

#[repr(C)]
struct CopyParams<T> {
    size: u32,
    queue: HANDLE,
    root: *const T,
    path: *const T,
    source: *const T,
    description: *const T,
    tagfile: *const T,
    directory: *const T,
    target: *const T,
    style: u32,
    layout: HANDLE,
    security: *const T,
}

const _: () = {
    assert!(std::mem::size_of::<CopyParams<u8>>() == 96);
    assert!(std::mem::size_of::<CopyParams<u16>>() == 96);
    assert!(std::mem::offset_of!(CopyParams<u16>, style) == 72);
};

fn source_path(root: &str, path: &str, source: &str, style: u32) -> String {
    // A fully qualified source overrides the media path. Plain filenames
    // retain their media root even with SP_COPY_SOURCE_ABSOLUTE.
    let mut full = if source.starts_with('@')
        || (style & SP_COPY_SOURCE_ABSOLUTE != 0
            && (source.as_bytes().get(1) == Some(&b':') || source.starts_with("\\\\")))
    {
        source.to_owned()
    } else {
        combine(&combine(root, path), source)
    };
    paths::apply_platform(&mut full);
    full
}

// SP_COPY_NODECOMP retains the source's filename (including a compressed
// extension) even if a different target filename was supplied.
fn copy_target(
    directory: &str,
    source: &str,
    target: Option<&str>,
    style: u32,
) -> Result<String, u32> {
    let leaf = source.rsplit(['\\', '/']).next().unwrap_or_default();
    let target = target.unwrap_or(leaf);
    if target.is_empty() || leaf.is_empty() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if style & SP_COPY_NODECOMP != 0 {
        let parent = target.rsplit_once(['\\', '/']).map_or("", |(dir, _)| dir);
        return Ok(combine(&combine(directory, parent), leaf));
    }
    Ok(combine(directory, target))
}

unsafe fn enqueue_copy<T: Unit>(p: CopyParams<T>) -> Result<(), u32> {
    check_building(p.queue)?;
    // LayoutInf is reserved on current Windows. Section-based queues resolve
    // layout records explicitly before building a copy operation.
    if !p.layout.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let file = required(p.source)?;
    let dir = T::input(p.directory).ok_or(ERROR_INVALID_PARAMETER)?;
    let target = copy_target(&dir, &file, T::input(p.target).as_deref(), p.style)?;
    let copy = CopyOp {
        source: source_path(
            &T::input(p.root).unwrap_or_default(),
            &T::input(p.path).unwrap_or_default(),
            &file,
            p.style,
        ),
        target,
        style: p.style,
        description: T::input(p.description),
        tagfile: T::input(p.tagfile),
        _security: T::input(p.security),
    };
    update_queue(p.queue, |queue| queue.copies.push(Arc::new(copy)))
}

unsafe fn indirect<T: Unit>(params: *const u8) -> BOOL {
    if params.is_null()
        || params.cast::<u32>().read_unaligned() as usize != std::mem::size_of::<CopyParams<T>>()
    {
        return result(Err(ERROR_INVALID_PARAMETER));
    }
    result(enqueue_copy(
        params.cast::<CopyParams<T>>().read_unaligned(),
    ))
}

pub unsafe extern "win64" fn SetupQueueCopyIndirectA(params: *const u8) -> BOOL {
    indirect::<u8>(params)
}

pub unsafe extern "win64" fn SetupQueueCopyIndirectW(params: *const u8) -> BOOL {
    indirect::<u16>(params)
}

pub unsafe extern "win64" fn SetupQueueCopyA(
    queue: HANDLE,
    root: LPCSTR,
    path: LPCSTR,
    source: LPCSTR,
    description: LPCSTR,
    tagfile: LPCSTR,
    directory: LPCSTR,
    target: LPCSTR,
    style: u32,
) -> BOOL {
    result(enqueue_copy(CopyParams {
        size: std::mem::size_of::<CopyParams<u8>>() as u32,
        queue,
        root,
        path,
        source,
        description,
        tagfile,
        directory,
        target,
        style,
        layout: NULL,
        security: std::ptr::null(),
    }))
}

pub unsafe extern "win64" fn SetupQueueCopyW(
    queue: HANDLE,
    root: LPCWSTR,
    path: LPCWSTR,
    source: LPCWSTR,
    description: LPCWSTR,
    tagfile: LPCWSTR,
    directory: LPCWSTR,
    target: LPCWSTR,
    style: u32,
) -> BOOL {
    result(enqueue_copy(CopyParams {
        size: std::mem::size_of::<CopyParams<u16>>() as u32,
        queue,
        root,
        path,
        source,
        description,
        tagfile,
        directory,
        target,
        style,
        layout: NULL,
        security: std::ptr::null(),
    }))
}

unsafe fn delete<T: Unit>(handle: HANDLE, first: *const T, second: *const T) -> Result<(), u32> {
    check_building(handle)?;
    let target = combine(&required(first)?, &T::input(second).unwrap_or_default());
    update_queue(handle, |q| q.deletes.push(Arc::new(target)))
}

pub unsafe extern "win64" fn SetupQueueDeleteA(
    handle: HANDLE,
    first: LPCSTR,
    second: LPCSTR,
) -> BOOL {
    result(delete(handle, first, second))
}

pub unsafe extern "win64" fn SetupQueueDeleteW(
    handle: HANDLE,
    first: LPCWSTR,
    second: LPCWSTR,
) -> BOOL {
    result(delete(handle, first, second))
}

unsafe fn rename<T: Unit>(
    handle: HANDLE,
    directory: *const T,
    old: *const T,
    target: *const T,
    new: *const T,
) -> Result<(), u32> {
    check_building(handle)?;
    let directory = T::input(directory).ok_or(ERROR_INVALID_PARAMETER)?;
    let source = combine(&directory, &required(old)?);
    let dest = combine(
        T::input(target).as_deref().unwrap_or(&directory),
        &required(new)?,
    );
    update_queue(handle, |q| q.renames.push(Arc::new((source, dest))))
}

pub unsafe extern "win64" fn SetupQueueRenameA(
    handle: HANDLE,
    directory: LPCSTR,
    old: LPCSTR,
    target: LPCSTR,
    new: LPCSTR,
) -> BOOL {
    result(rename(handle, directory, old, target, new))
}

pub unsafe extern "win64" fn SetupQueueRenameW(
    handle: HANDLE,
    directory: LPCWSTR,
    old: LPCWSTR,
    target: LPCWSTR,
    new: LPCWSTR,
) -> BOOL {
    result(rename(handle, directory, old, target, new))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::to_wide_z;
    use crate::teb::last_error;
    use std::ptr::{null, null_mut};

    #[test]
    fn queue_counts_flags_and_closed_handles_are_independent() {
        unsafe {
            let one = SetupOpenFileQueue();
            let two = SetupOpenFileQueue();
            assert_ne!(one, two);
            let mut raw = [0xabu8; 6];
            let out = raw.as_mut_ptr().add(1).cast::<u32>();
            assert_eq!(SetupGetFileQueueFlags(one, out), TRUE);
            assert_eq!(out.read_unaligned(), 0);
            assert_eq!(pSetupSetQueueFlags(one, 3), TRUE);
            assert_eq!(SetupSetFileQueueFlags(one, 1, 0), TRUE);
            assert_eq!(pSetupGetQueueFlags(one), 2);
            assert_eq!(pSetupGetQueueFlags(two), 0);
            assert_eq!(SetupGetFileQueueCount(one, 3, out), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(SetupGetFileQueueCount(one, 0, null_mut()), FALSE);
            assert_eq!(
                SetupQueueDeleteW(one, to_wide_z("Q:/delete.bin").as_ptr(), null()),
                TRUE
            );
            assert_eq!(
                SetupQueueRenameA(
                    one,
                    b"Q:\\old\0".as_ptr(),
                    b"ab\0".as_ptr(),
                    null(),
                    b"cd\0".as_ptr()
                ),
                TRUE
            );
            assert_eq!(
                SetupQueueRenameW(
                    one,
                    to_wide_z("here").as_ptr(),
                    to_wide_z("item").as_ptr(),
                    to_wide_z("there").as_ptr(),
                    to_wide_z("new").as_ptr()
                ),
                TRUE
            );
            for (op, count) in [(FILEOP_RENAME, 2), (FILEOP_DELETE, 1), (FILEOP_COPY, 0)] {
                assert_eq!(SetupGetFileQueueCount(one, op, out), TRUE);
                assert_eq!(out.read_unaligned(), count);
                assert_eq!(SetupGetFileQueueCount(two, op, out), TRUE);
                assert_eq!(out.read_unaligned(), 0);
            }
            assert_eq!(raw, [0xab, 0, 0, 0, 0, 0xab]);
            let snapshot = with_queue(one, |q| q.clone()).unwrap();
            assert_eq!(snapshot.deletes[0].as_str(), "Q:/delete.bin");
            assert_eq!(
                *snapshot.renames[0],
                (r"Q:\old\ab".into(), r"Q:\old\cd".into())
            );
            assert_eq!(SetupCloseFileQueue(one), TRUE);
            assert_eq!(SetupGetFileQueueCount(one, 0, out), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_HANDLE);
            assert_eq!(SetupCloseFileQueue(one), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_HANDLE);
            assert_eq!(SetupQueueDeleteA(one, null(), null()), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_HANDLE);
            assert_eq!(
                SetupQueueRenameW(one, null(), null(), null(), null()),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INVALID_HANDLE);
            assert_eq!(SetupCloseFileQueue(two), TRUE);
        }
    }

    #[test]
    fn copy_parameters_are_read_unaligned_and_own_their_strings() {
        unsafe {
            let h = SetupOpenFileQueue();
            let mut raw = [0xccu8; 98];
            let params = raw.as_mut_ptr().add(1);
            params.cast::<u32>().write_unaligned(95);
            assert_eq!(SetupQueueCopyIndirectW(params), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(SetupQueueCopyIndirectA(null()), FALSE);
            let mut source = to_wide_z("wïde");
            let root = to_wide_z("R:\\");
            let dir = to_wide_z("Q:\\dst");
            let p = CopyParams {
                size: 96,
                queue: h,
                root: root.as_ptr(),
                path: null(),
                source: source.as_ptr(),
                description: null(),
                tagfile: null(),
                directory: dir.as_ptr(),
                target: null(),
                style: 42,
                layout: NULL,
                security: null(),
            };
            params.cast::<CopyParams<u16>>().write_unaligned(p);
            assert_eq!(SetupQueueCopyIndirectW(params), TRUE);
            source.fill(0);
            let snapshot = with_queue(h, |q| q.clone()).unwrap();
            assert_eq!(snapshot.copies.len(), 1);
            assert_eq!(snapshot.copies[0].source, r"R:\wïde");
            assert_eq!(snapshot.copies[0].target, r"Q:\dst\wïde");
            assert_eq!(snapshot.copies[0].style, 42);
            assert_eq!((raw[0], raw[97]), (0xcc, 0xcc));
            assert_eq!(
                SetupQueueCopyW(
                    h,
                    null(),
                    null(),
                    null(),
                    null(),
                    null(),
                    dir.as_ptr(),
                    null(),
                    0
                ),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(SetupCloseFileQueue(h), TRUE);
        }
        let _: unsafe extern "win64" fn(
            HANDLE,
            LPCSTR,
            LPCSTR,
            LPCSTR,
            LPCSTR,
            LPCSTR,
            LPCSTR,
            LPCSTR,
            u32,
        ) -> BOOL = SetupQueueCopyA;
        let _: unsafe extern "win64" fn(HANDLE, u32, HWND, usize, LPVOID, *mut u32) -> BOOL =
            SetupScanFileQueueW;
        for (name, target) in [
            ("SetupQueueCopyA", SetupQueueCopyA as *const ()),
            (
                "SetupQueueCopyIndirectW",
                SetupQueueCopyIndirectW as *const (),
            ),
            ("SetupScanFileQueueW", SetupScanFileQueueW as *const ()),
            ("pSetupGetQueueFlags", pSetupGetQueueFlags as *const ()),
        ] {
            assert_eq!(crate::lookup("setupapi.dll", name), Some(target), "{name}");
        }
    }
}
