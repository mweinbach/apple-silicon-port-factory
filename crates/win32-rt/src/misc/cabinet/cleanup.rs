// SPDX-License-Identifier: LGPL-2.1-or-later
//! DeleteExtractedFiles consumes the list returned by cabinet!Extract.
//! The ABI and ownership contract are from the Microsoft Cabinet DevNotes.
//! The SESSION and FILELIST prefixes match Wine 12.0-rc2 dlls/cabinet/
//! tests/extract.c and cabinet_main.c, copyright 2002 Patrik Stridvall.
//! See LICENSE-LGPL-2.1 and THIRD_PARTY_NOTICES.md.

use super::*;
use crate::kernel32::memory::inaccessible;
use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hash};
use std::mem::size_of;
use std::ptr::{addr_of, addr_of_mut, null_mut};
use std::sync::OnceLock;

/// Public FILELIST comes first and remains a separately releasable process
/// heap allocation. Extra allocation bytes let callers retain, copy, edit
/// DoExtract, or free a list by hand without leaking a global side table.
#[repr(C)]
#[derive(Clone, Copy)]
struct Owned {
    item: FILELIST,
    len: usize,
    pair: u64,
    published: u64,
}

fn tag(value: impl Hash) -> u64 {
    static SEED: OnceLock<RandomState> = OnceLock::new();
    SEED.get_or_init(RandomState::new).hash_one(value) | 1
}

fn pair(node: *mut FILELIST, name: *mut u8, len: usize) -> u64 {
    tag(("cabinet FILELIST", node as usize, name as usize, len))
}

pub(in crate::misc::cabinet) unsafe fn allocate(
    name: &str,
    next: *mut FILELIST,
) -> Result<*mut FILELIST, u32> {
    let len = name.len();
    if len >= CB_MAX_FILENAME {
        return Err(ERROR_INVALID_NAME);
    }
    let node = crate::heap::alloc(size_of::<Owned>(), true).cast::<FILELIST>();
    if node.is_null() {
        return Err(ERROR_NOT_ENOUGH_MEMORY);
    }
    let text = crate::heap::alloc(len + 1 + size_of::<u64>(), true).cast::<u8>();
    if text.is_null() {
        crate::heap::free(node.cast());
        return Err(ERROR_NOT_ENOUGH_MEMORY);
    }
    let pair = pair(node, text, len);
    std::ptr::copy_nonoverlapping(name.as_ptr(), text, len);
    text.add(len + 1).cast::<u64>().write_unaligned(pair);
    node.cast::<Owned>().write_unaligned(Owned {
        item: FILELIST {
            FileName: text,
            next,
            DoExtract: crate::types::TRUE,
        },
        len,
        pair,
        published: 0,
    });
    Ok(node)
}

unsafe fn owned(node: *mut FILELIST) -> Option<Owned> {
    let readable = |p: usize, n: usize| {
        p != 0 && inaccessible(p, n, false).is_none() && inaccessible(p, n, true).is_none()
    };
    if !readable(node as usize, size_of::<Owned>())
        || crate::heap::size(node.cast())? != size_of::<Owned>()
    {
        return None;
    }
    let data = node.cast::<Owned>().read_unaligned();
    let name = data.item.FileName;
    if data.len >= CB_MAX_FILENAME || data.pair != pair(node, name, data.len) {
        return None;
    }
    let n = data.len + 1 + size_of::<u64>();
    if !readable(name as usize, n)
        || crate::heap::size(name.cast())? != n
        || name.add(data.len + 1).cast::<u64>().read_unaligned() != data.pair
    {
        return None;
    }
    Some(data)
}

// Bind a completed extraction to its directory, actual leaf and file
// identity. A filename from guest memory alone never selects a deletion.
// Replacing the file, modifying it, adding links or redirecting the mount
// invalidates the saved result. No host path or file descriptor escapes.
fn identity(pair: u64, parent: &File, leaf: &CStr, file: &File) -> Result<u64, u32> {
    let directory = parent.metadata().map_err(io_error)?;
    let m = file.metadata().map_err(io_error)?;
    if !m.is_file() || m.nlink() != 1 || m.permissions().readonly() {
        return Err(ERROR_ACCESS_DENIED);
    }
    Ok(tag((
        "cabinet output",
        pair,
        directory.dev(),
        directory.ino(),
        leaf.to_bytes(),
        (
            m.dev(),
            m.ino(),
            m.len(),
            m.mtime(),
            m.mtime_nsec(),
            m.ctime(),
            m.ctime_nsec(),
        ),
    )))
}

/// Called only after successful decoding, flush and final rename. A filter
/// or a caller-created list does not give Cabinet ownership of its memory.
pub(super) unsafe fn completed(output: &PendingFile) {
    let node = output.node;
    if node.is_null() {
        return;
    }
    let Some(data) = owned(node) else { return };
    if let Ok(id) = identity(data.pair, &output.parent, &output.leaf, &output.file) {
        addr_of_mut!((*node.cast::<Owned>()).published).write_unaligned(id);
    }
}

unsafe fn remove(directory: &[u8], owned: &Owned) -> Result<(), u32> {
    if owned.published == 0 {
        return Ok(());
    }
    let bytes = std::slice::from_raw_parts(owned.item.FileName, owned.len + 1);
    let name = bytes
        .strip_suffix(&[0])
        .filter(|s| valid_member(s))
        .ok_or(ERROR_INVALID_NAME)?;
    let name = std::str::from_utf8(name)
        .map_err(|_| ERROR_INVALID_NAME)?
        .replace('/', "\\");
    let len = directory
        .iter()
        .position(|&b| b == 0)
        .ok_or(ERROR_INVALID_NAME)?;
    let dir = std::str::from_utf8(&directory[..len]).map_err(|_| ERROR_INVALID_NAME)?;
    if dir.is_empty() {
        return Err(ERROR_PATH_NOT_FOUND);
    }
    let full = format!("{}\\{name}", dir.trim_end_matches(['\\', '/']));
    let (parent, leaf) = full.rsplit_once('\\').ok_or(ERROR_INVALID_NAME)?;
    // Directory::open refuses linked descendants and never creates parents.
    let parent = if parent.ends_with(':') {
        format!("{parent}\\")
    } else {
        parent.to_owned()
    };
    let folder = Directory::open(&parent)?;
    let (_, host, name) = folder.child(leaf)?;
    if path::is_protected_host_remove_or_rename(&host) {
        return Err(ERROR_ACCESS_DENIED);
    }
    let fd = libc::openat(
        folder.file.as_raw_fd(),
        name.as_ptr(),
        libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC,
    );
    if fd < 0 {
        let error = io::Error::last_os_error();
        return if error.kind() == io::ErrorKind::NotFound {
            Ok(())
        } else {
            Err(io_error(error))
        };
    }
    let file = File::from_raw_fd(fd);
    if path::is_protected_fd(fd)
        || identity(owned.pair, &folder.file, &name, &file)? != owned.published
        || !same_entry(&folder.file, &name, &file)
    {
        return Err(ERROR_ACCESS_DENIED);
    }
    if libc::unlinkat(folder.file.as_raw_fd(), name.as_ptr(), 0) != 0 {
        return Err(io_error(io::Error::last_os_error()));
    }
    Ok(())
}

pub(in crate::misc::cabinet) unsafe fn delete(session: *mut SESSION) -> Result<(), u32> {
    if session.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if inaccessible(session as usize, size_of::<SESSION>(), false).is_some() {
        return Err(ERROR_NOACCESS);
    }
    let head = addr_of_mut!((*session).FileList);
    if inaccessible(head as usize, size_of::<*mut FILELIST>(), true).is_some() {
        return Err(ERROR_NOACCESS);
    }
    let mut node = head.read_unaligned();
    if node.is_null() {
        return Ok(());
    }
    // Check all allocation pairs before following the list a second time.
    // Never free an arbitrary pointer or partly release a cycle.
    let mut seen = HashSet::new();
    let mut entries = Vec::new();
    while !node.is_null() {
        if !seen.insert(node) {
            return Err(ERROR_INVALID_DATA);
        }
        let data = owned(node).ok_or(ERROR_INVALID_DATA)?;
        entries.push((node, data));
        node = data.item.next;
    }
    let directory = addr_of!((*session).Destination).read_unaligned();
    head.write_unaligned(null_mut());
    let mut failure = None;
    for (node, data) in entries {
        if let Err(error) = remove(&directory, &data) {
            failure.get_or_insert(error);
        }
        crate::heap::free(data.item.FileName.cast());
        crate::heap::free(node.cast());
    }
    failure.map_or(Ok(()), Err)
}
