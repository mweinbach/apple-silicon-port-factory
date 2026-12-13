//! SHFileOperation collision copies and SHFreeNameMappings. ABI and mapping
//! ownership based on Wine 12.0-rc2 dlls/shell32/shlfileop.c.
//! Copyright 2000 Juergen Schmied, 2002 Andriy Palamarchuk,
//! 2004 Dietrich Teickner (from Odin) and Rolf Kalbermatter.
//! include/shellapi.h, Copyright (C) the Wine project.
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! Wine leaves the two collision flags unsupported. Follow the Microsoft SDK
//! SHFILEOPSTRUCT and SHNAMEMAPPING contracts for their meaning and layout.

use super::wine_paths::{checked_host, checked_units, readable, valid_mutation_path, writable};
use super::{
    notify, PathFindExtensionW, FOF_ALLOWUNDO, FOF_MULTIDESTFILES, FO_COPY, MAX_PATH_CHARS,
    SHFILEOPSTRUCTW,
};
use crate::kernel32::file;
use crate::misc::{comctl32, windows_storage};
use crate::strings::{to_wide_z, wlower};
use crate::teb::last_error;
use crate::thread::defer_lock;
use crate::types::*;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::ptr::{addr_of, addr_of_mut, null_mut};
use std::sync::{LazyLock, Mutex};

const FOF_SILENT: u16 = 0x0004;
const FOF_RENAMEONCOLLISION: u16 = 0x0008;
const FOF_WANTMAPPINGHANDLE: u16 = 0x0020;
const FOF_SIMPLEPROGRESS: u16 = 0x0100;
const FOF_NOCOPYSECURITYATTRIBS: u16 = 0x0800;
const FOF_WANTNUKEWARNING: u16 = 0x4000;

// Legacy SHFileOperation return codes, not HRESULTs.
const DE_MANYSRC1DEST: DWORD = 0x72;
const DE_PATHTOODEEP: DWORD = 0x79;
const DE_MANYDEST: DWORD = 0x7a;
const DE_INVALIDFILES: DWORD = 0x7c;

#[repr(C)]
struct Mapping {
    old: LPVOID,
    new: LPVOID,
    old_chars: i32,
    new_chars: i32,
}

const _: () = assert!(std::mem::size_of::<Mapping>() == 24);

enum Text {
    A(Vec<u8>),
    W(Vec<u16>),
}

impl Text {
    fn new(text: &str, wide: bool) -> Self {
        if wide {
            Self::W(to_wide_z(text))
        } else {
            // CP_ACP is UTF-8 in this runtime.
            let mut bytes = text.as_bytes().to_vec();
            bytes.push(0);
            Self::A(bytes)
        }
    }

    fn parts(&mut self) -> (LPVOID, i32) {
        match self {
            Self::A(bytes) => (bytes.as_mut_ptr().cast(), bytes.len() as i32 - 1),
            Self::W(units) => (units.as_mut_ptr().cast(), units.len() as i32 - 1),
        }
    }
}

// Keep the string owners private. A caller can inspect or modify DSA items.
// Destruction must never free pointers obtained from mutable guest memory.
type Names = Vec<[Text; 2]>;
static LIVE: LazyLock<Mutex<HashMap<usize, Names>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

pub unsafe extern "win64" fn SHFreeNameMappings(handle: HANDLE) {
    if handle.is_null() {
        return;
    }
    let owned = defer_lock(&LIVE).remove(&(handle as usize));
    if owned.is_some() {
        comctl32::DSA_Destroy(handle);
    }
}

#[derive(Default)]
struct Mappings {
    handle: HANDLE,
    names: Names,
}

impl Mappings {
    unsafe fn add(&mut self, job: &CopyJob, wide: bool) -> Result<(), DWORD> {
        if self.handle.is_null() {
            self.handle = comctl32::DSA_Create(std::mem::size_of::<Mapping>() as i32, 8);
            if self.handle.is_null() {
                return Err(err::ERROR_NOT_ENOUGH_MEMORY);
            }
        }
        let mut pair = [Text::new(&job.source, wide), Text::new(&job.target, wide)];
        let (old, old_chars) = pair[0].parts();
        let (new, new_chars) = pair[1].parts();
        let row = Mapping {
            old,
            new,
            old_chars,
            new_chars,
        };
        if comctl32::DSA_InsertItem(self.handle, i32::MAX, addr_of!(row).cast()) == -1 {
            return Err(err::ERROR_NOT_ENOUGH_MEMORY);
        }
        self.names.push(pair);
        Ok(())
    }

    unsafe fn undo_last(&mut self) {
        self.names.pop();
        comctl32::DSA_DeleteItem(self.handle, self.names.len() as i32);
    }

    unsafe fn publish(self) -> HANDLE {
        if self.names.is_empty() {
            comctl32::DSA_Destroy(self.handle);
            return null_mut();
        }
        defer_lock(&LIVE).insert(self.handle as usize, self.names);
        self.handle
    }

    unsafe fn finish(
        self,
        op: *mut SHFILEOPSTRUCTW,
        allocation: Option<usize>,
        want: bool,
        code: DWORD,
    ) -> i32 {
        // Copy notifications synchronously call guest window procedures. They
        // can unmap the request, revoke write access, or free a heap block.
        // Never publish a handle whose ownership cannot reach the caller.
        if !readable(op, 1)
            || allocation.is_some_and(|n| crate::heap::size(op.cast()) != Some(n))
            || !writable(addr_of_mut!((*op).f_any_operations_aborted), 1)
            || (want && !writable(addr_of_mut!((*op).h_name_mappings), 1))
        {
            comctl32::DSA_Destroy(self.handle);
            return err::ERROR_NOACCESS as i32;
        }
        if want {
            addr_of_mut!((*op).h_name_mappings).write_unaligned(self.publish());
        }
        addr_of_mut!((*op).f_any_operations_aborted)
            .write_unaligned((code != err::ERROR_SUCCESS) as BOOL);
        code as i32
    }
}

/// Read an A/W multistring without interpreting the names. A null pointer
/// behaves like an empty list. The operation decides which lists are required,
/// and whether relative paths and wildcards can be used.
pub(super) unsafe fn paths(input: LPCWSTR, wide: bool) -> Result<Vec<String>, DWORD> {
    const LIST_LIMIT: usize = 32768;
    if input.is_null() {
        return Ok(Vec::new());
    }
    let mut result = Vec::new();
    let mut at = 0usize;
    let mut end = LIST_LIMIT;
    while at < end {
        // SHFileOperation bounds each component to MAX_PATH including NUL.
        // The list may contain many such components and one final NUL.
        let cap = (end - at).min(MAX_PATH_CHARS);
        let (text, len) = if wide {
            let units = checked_units(input.wrapping_add(at), cap)?;
            let len = units.len();
            (
                String::from_utf16(&units).map_err(|_| err::ERROR_NO_UNICODE_TRANSLATION)?,
                len,
            )
        } else {
            let bytes = checked_units(input.cast::<u8>().wrapping_add(at), cap)?;
            let len = bytes.len();
            (
                String::from_utf8(bytes).map_err(|_| err::ERROR_NO_UNICODE_TRANSLATION)?,
                len,
            )
        };
        if at == 0 {
            // Only the first component starts at the guest allocation base.
            if let Some(bytes) = crate::heap::size(input.cast_mut().cast()) {
                end = end.min(if wide { bytes / 2 } else { bytes });
            }
        }
        if len == 0 {
            return Ok(result);
        }
        if len == MAX_PATH_CHARS {
            return Err(DE_PATHTOODEEP);
        }
        if len == cap {
            break;
        }
        result.push(text);
        at += len + 1;
    }
    Err(if end < LIST_LIMIT {
        err::ERROR_NOACCESS
    } else {
        DE_PATHTOODEEP
    })
}

unsafe fn files(input: LPCWSTR, wide: bool) -> Result<Vec<String>, DWORD> {
    if input.is_null() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let raw = paths(input, wide)?;
    if raw.is_empty() {
        return Err(DE_INVALIDFILES);
    }
    let mut result = Vec::with_capacity(raw.len());
    for text in raw {
        let text = text.replace('/', "\\");
        if text.starts_with(r"\\?\")
            || text.starts_with(r"\\.\")
            || text.contains(['"', '<', '>', '|'])
        {
            return Err(DE_INVALIDFILES);
        }
        if text.contains(['*', '?']) {
            return Err(err::ERROR_NOT_SUPPORTED);
        }
        let mut path = crate::path::absolute(&text);
        if text.ends_with('\\') && !path.ends_with('\\') {
            path.push('\\');
        }
        if path.encode_utf16().count() >= MAX_PATH_CHARS {
            return Err(DE_PATHTOODEEP);
        }
        if !valid_mutation_path(&path)
            || path
                .as_bytes()
                .get(2..)
                .is_some_and(|tail| tail.contains(&b':'))
        {
            return Err(DE_INVALIDFILES);
        }
        result.push(path);
    }
    Ok(result)
}

struct CopyJob {
    source: String,
    source_host: PathBuf,
    target: String,
    host: PathBuf,
    renamed: bool,
}

unsafe fn plan_copy(
    sources: Vec<String>,
    destinations: Vec<String>,
    multi: bool,
    wide: bool,
) -> Result<Vec<CopyJob>, DWORD> {
    if multi && destinations.len() < sources.len() {
        return Err(DE_MANYSRC1DEST);
    }
    if destinations.len() > if multi { sources.len() } else { 1 } {
        return Err(DE_MANYDEST);
    }
    // Compare names the same way as the shell's other UTF-16 operations.
    // The destination does not exist yet, so host case folding cannot help.
    let reservation = |units: &[u16]| units.iter().copied().map(wlower).collect::<Vec<_>>();
    let mut reserved = HashSet::new();
    let mut jobs = Vec::new();
    for (i, source) in sources.into_iter().enumerate() {
        let src = checked_host(&source, false)?;
        let meta = src
            .symlink_metadata()
            .map_err(|e| super::io_err_win32(&e) as DWORD)?;
        if !meta.is_file() || source.ends_with('\\') {
            return Err(err::ERROR_NOT_SUPPORTED);
        }
        let output = &destinations[if multi { i } else { 0 }];
        let base = checked_host(output, true)?;
        let directory = match base.symlink_metadata() {
            Ok(meta) if meta.is_dir() => true,
            Ok(meta) if meta.is_file() => false,
            Ok(_) => return Err(err::ERROR_ACCESS_DENIED),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
            Err(e) => return Err(super::io_err_win32(&e) as DWORD),
        };
        let requested = if directory {
            let (_, name) = source.rsplit_once('\\').ok_or(DE_INVALIDFILES)?;
            format!(r"{}\{name}", output.trim_end_matches('\\'))
        } else {
            if output.ends_with('\\') {
                return Err(err::ERROR_PATH_NOT_FOUND);
            }
            if !multi && i != 0 {
                return Err(DE_MANYSRC1DEST);
            }
            output.clone()
        };
        // Use the same " (2)" suffix policy as PathMakeUniqueName. Reserve
        // names within this batch before any I/O so equal basenames are safe.
        let full = to_wide_z(&requested);
        let extension = PathFindExtensionW(full.as_ptr()).offset_from(full.as_ptr()) as usize;
        let chosen = windows_storage::unique_shell_name(
            &full[..full.len() - 1],
            extension,
            MAX_PATH_CHARS,
            |candidate| {
                let units = &candidate[..candidate.len() - 1];
                reserved.contains(&reservation(units))
                    || file::host_path(&String::from_utf16_lossy(units))
                        .is_ok_and(|host| host.symlink_metadata().is_ok())
            },
        )
        .ok_or(DE_PATHTOODEEP)?;
        let target =
            String::from_utf16(&chosen[..chosen.len() - 1]).map_err(|_| DE_INVALIDFILES)?;
        if !wide && (source.len() >= MAX_PATH_CHARS || target.len() >= MAX_PATH_CHARS) {
            return Err(DE_PATHTOODEEP);
        }
        let host = checked_host(&target, true)?;
        let renamed = target != requested;
        reserved.insert(reservation(&chosen[..chosen.len() - 1]));
        jobs.push(CopyJob {
            source,
            source_host: src,
            target,
            host,
            renamed,
        });
    }
    Ok(jobs)
}

unsafe fn copy(
    op: *const SHFILEOPSTRUCTW,
    wide: bool,
    flags: u16,
    mappings: &mut Mappings,
) -> Result<(), DWORD> {
    if addr_of!((*op).w_func).read_unaligned() != FO_COPY
        || flags & (FOF_ALLOWUNDO | FOF_NOCOPYSECURITYATTRIBS | FOF_WANTNUKEWARNING) != 0
        || flags & (FOF_SIMPLEPROGRESS | FOF_SILENT) == FOF_SIMPLEPROGRESS
    {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    let from = files(addr_of!((*op).p_from).read_unaligned(), wide)?;
    let to = files(addr_of!((*op).p_to).read_unaligned(), wide)?;
    let jobs = plan_copy(from, to, flags & FOF_MULTIDESTFILES != 0, wide)?;
    execute(jobs, flags, wide, mappings)
}

unsafe fn execute(
    jobs: Vec<CopyJob>,
    flags: u16,
    wide: bool,
    mappings: &mut Mappings,
) -> Result<(), DWORD> {
    for job in jobs {
        // A previous copy may have dispatched a guest notification. Recheck
        // the selected mount and file kind before using each remaining job.
        if checked_host(&job.source, false)? != job.source_host
            || checked_host(&job.target, true)? != job.host
            || !job
                .source_host
                .symlink_metadata()
                .map_err(|e| super::io_err_win32(&e) as DWORD)?
                .is_file()
        {
            return Err(err::ERROR_ACCESS_DENIED);
        }
        let record = job.renamed && flags & FOF_WANTMAPPINGHANDLE != 0;
        if record {
            mappings.add(&job, wide)?;
        }
        // Never overwrite another writer that claimed the name since the
        // preflight. Keep only mappings for successfully completed copies.
        if file::CopyFileW(
            to_wide_z(&job.source).as_ptr(),
            to_wide_z(&job.target).as_ptr(),
            TRUE,
        ) == FALSE
        {
            let error = last_error();
            if record {
                mappings.undo_last();
            }
            return Err(if error == 0 {
                err::ERROR_ACCESS_DENIED
            } else {
                error
            });
        }
        notify::created(&job.host, false);
    }
    Ok(())
}

/// Called before the general SHFileOperation path. A/W layouts differ only
/// in the encoding of strings pointed to by pFrom and pTo.
pub(super) unsafe fn file_operation(op: *mut u8, wide: bool) -> Option<i32> {
    let op = op.cast::<SHFILEOPSTRUCTW>();
    if !readable(op, 1) {
        return Some(err::ERROR_NOACCESS as i32);
    }
    let flags = addr_of!((*op).f_flags).read_unaligned();
    let want = flags & FOF_WANTMAPPINGHANDLE != 0;
    let slot = addr_of_mut!((*op).h_name_mappings);
    let aborted = addr_of_mut!((*op).f_any_operations_aborted);
    if !writable(aborted, 1) || (want && !writable(slot, 1)) {
        return Some(err::ERROR_NOACCESS as i32);
    }
    if flags & FOF_RENAMEONCOLLISION == 0 {
        if want {
            slot.write_unaligned(null_mut());
        }
        return None;
    }
    let allocation = crate::heap::size(op.cast());
    let mut mappings = Mappings::default();
    let code = match copy(op, wide, flags, &mut mappings) {
        Ok(()) => err::ERROR_SUCCESS,
        Err(code) => code,
    };
    if code == err::ERROR_NOT_SUPPORTED {
        log::warn!("SHFileOperation collision handling requires regular-file copies without wildcards, undo, security or progress options (flags {flags:#06x})");
    }
    Some(mappings.finish(op, allocation, want, code))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::shell32::{SHFileOperationA, SHFileOperationW};
    use crate::strings::{from_ansi, from_wide};
    use std::fs;

    const BOTH: u16 = FOF_RENAMEONCOLLISION | FOF_WANTMAPPINGHANDLE;
    const UNUSED: HANDLE = usize::MAX as HANDLE;

    struct Folder {
        root: PathBuf,
        _mount: crate::path::tests::ScopedMountGuard,
    }

    impl Folder {
        fn new() -> Self {
            let nonce = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let root = std::env::temp_dir()
                .join(format!("pf_shell_mapping_{}_{nonce}", std::process::id()));
            fs::create_dir(&root).unwrap();
            for name in ["first", "second", "out"] {
                fs::create_dir(root.join(name)).unwrap();
            }
            let guard = crate::path::tests::scoped_mount_for_test(r"Q:\Mapping", &root);
            Self {
                root,
                _mount: guard,
            }
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    fn multi(paths: &[&str]) -> Vec<u16> {
        paths
            .iter()
            .flat_map(|s| to_wide_z(s))
            .chain(Some(0))
            .collect()
    }

    // Fill SHFILEOPSTRUCT manually to exercise the Win64 pointer offsets and
    // unaligned Win64 reads. The output slot is ignored unless WANT is set.
    unsafe fn invoke(wide: bool, flags: u16, from: LPCVOID, to: LPCVOID) -> (DWORD, HANDLE) {
        let mut bytes = [0xa5u8; 58];
        let op = bytes.as_mut_ptr().add(1);
        op.write_bytes(0, 56);
        op.add(8).cast::<DWORD>().write_unaligned(FO_COPY);
        op.add(16).cast::<LPCVOID>().write_unaligned(from);
        op.add(24).cast::<LPCVOID>().write_unaligned(to);
        op.add(32).cast::<u16>().write_unaligned(flags);
        op.add(36).cast::<BOOL>().write_unaligned(-1);
        op.add(40).cast::<HANDLE>().write_unaligned(UNUSED);
        let code = if wide {
            SHFileOperationW(op)
        } else {
            SHFileOperationA(op)
        } as DWORD;
        assert_eq!((bytes[0], bytes[57]), (0xa5, 0xa5));
        assert_eq!(
            op.add(36).cast::<BOOL>().read_unaligned(),
            (code != 0) as BOOL
        );
        (code, op.add(40).cast::<HANDLE>().read_unaligned())
    }

    #[test]
    fn raw_lists_preserve_spelling_and_accept_unaligned_wide_or_ansi_units() {
        let entries = [r"sub\*.txt", "Café.v2", "../keep/./relative", "C:/Folder/?"];
        let mut wide = vec![0xa5];
        for unit in multi(&entries) {
            wide.extend_from_slice(&unit.to_le_bytes());
        }
        wide.extend_from_slice(&[b'x', 0, 0, 0]);
        let ansi = format!("{}\0\0ignored\0", entries.join("\0"));
        unsafe {
            assert_eq!(paths(wide.as_ptr().add(1).cast(), true).unwrap(), entries);
            assert_eq!(paths(ansi.as_ptr().cast(), false).unwrap(), entries);
            for wide in [true, false] {
                assert!(paths(std::ptr::null(), wide).unwrap().is_empty());
                assert!(paths([0u16; 2].as_ptr(), wide).unwrap().is_empty());
                assert_eq!(paths(usize::MAX as LPCWSTR, wide), Err(err::ERROR_NOACCESS));
            }
        }
    }

    #[test]
    fn raw_lists_reject_malformed_text_or_a_missing_second_terminator() {
        unsafe {
            assert_eq!(
                paths([0xd800u16, 0, 0].as_ptr(), true),
                Err(err::ERROR_NO_UNICODE_TRANSLATION)
            );
            assert_eq!(
                paths([0xffu8, 0, 0].as_ptr().cast(), false),
                Err(err::ERROR_NO_UNICODE_TRANSLATION)
            );
            for (bytes, wide) in [
                (&b"a\0b\0"[..], false),
                (&b"a\0b"[..], false),
                (&b"a\0\0\0b\0\0\0"[..], true),
                (&b"a\0\0\0b\0\0\0\0"[..], true),
                (&b"a\0\0\0b\0"[..], true),
            ] {
                let block = crate::heap::alloc(bytes.len(), false);
                assert!(!block.is_null());
                block
                    .cast::<u8>()
                    .copy_from_nonoverlapping(bytes.as_ptr(), bytes.len());
                assert_eq!(paths(block.cast(), wide), Err(err::ERROR_NOACCESS));
                assert!(crate::heap::free(block));
            }
            let long = vec![b'x'; MAX_PATH_CHARS];
            assert_eq!(paths(long.as_ptr().cast(), false), Err(DE_PATHTOODEEP));
            let mut full = [b'x'; 256].repeat(128);
            for chunk in full.chunks_exact_mut(256) {
                chunk[255] = 0;
            }
            assert_eq!(paths(full.as_ptr().cast(), false), Err(DE_PATHTOODEEP));
            full[32766] = 0;
            let names = paths(full.as_ptr().cast(), false).unwrap();
            assert_eq!(names.len(), 128);
            assert_eq!(names[127].len(), 254);
        }
    }

    #[test]
    fn ordinary_operations_validate_both_lists_before_touching_the_filesystem() {
        let fixture = Folder::new();
        let root = &fixture.root;
        fs::write(root.join("first/item"), b"source").unwrap();
        let from = multi(&[r"Q:\Mapping\first\item"]);
        let to = b"Q:\\Mapping\\out\\new\0\0";
        unsafe {
            // The A and W entry points share this parser without requesting
            // automatic renames. An invalid list must abort before copying.
            assert_eq!(
                invoke(
                    true,
                    FOF_WANTMAPPINGHANDLE,
                    from.as_ptr().cast(),
                    usize::MAX as LPCVOID
                ),
                (err::ERROR_NOACCESS, null_mut())
            );
            assert_eq!(
                invoke(false, 0, [0xffu8, 0, 0].as_ptr().cast(), to.as_ptr().cast()),
                (err::ERROR_NO_UNICODE_TRANSLATION, UNUSED)
            );
            assert_eq!(fs::read_dir(root.join("out")).unwrap().count(), 0);
            let from_a = b"Q:\\Mapping\\first\\item\0\0";
            assert_eq!(
                invoke(
                    false,
                    FOF_WANTMAPPINGHANDLE,
                    from_a.as_ptr().cast(),
                    to.as_ptr().cast()
                ),
                (0, null_mut())
            );
            assert_eq!(fs::read(root.join("out/new")).unwrap(), b"source");
            assert_eq!(fs::read(root.join("first/item")).unwrap(), b"source");
        }
    }

    #[test]
    fn mapping_export_uses_only_owned_dsa_handles() {
        let free: unsafe extern "win64" fn(HANDLE) = SHFreeNameMappings;
        assert_eq!(
            crate::lookup("shell32.dll", "SHFreeNameMappings"),
            Some(free as *const ())
        );
        assert_eq!(std::mem::size_of::<Mapping>(), 24);
        assert_eq!(std::mem::offset_of!(Mapping, old_chars), 16);
        unsafe {
            let other = comctl32::DSA_Create(24, 1);
            SHFreeNameMappings(other);
            assert_eq!(comctl32::DSA_Destroy(other), TRUE);
            SHFreeNameMappings(null_mut());
            SHFreeNameMappings(UNUSED);
        }
    }

    #[test]
    fn inaccessible_outputs_release_every_unpublished_mapping() {
        let job = CopyJob {
            source: r"Q:\Mapping\first\name".into(),
            source_host: PathBuf::new(),
            target: r"Q:\Mapping\out\name (2)".into(),
            host: PathBuf::new(),
            renamed: true,
        };
        unsafe {
            let small = crate::heap::alloc(4, true);
            assert!(!small.is_null());
            for op in [UNUSED, small] {
                let mut pending = Mappings::default();
                pending.add(&job, true).unwrap();
                let handle = pending.handle;
                assert_eq!(
                    pending.finish(op.cast(), None, true, err::ERROR_SUCCESS),
                    err::ERROR_NOACCESS as i32
                );
                assert!(!defer_lock(&LIVE).contains_key(&(handle as usize)));
                assert_eq!(comctl32::DSA_Destroy(handle), FALSE);
            }
            assert!(crate::heap::free(small));
        }
    }

    #[test]
    fn wide_multiple_collisions_reserve_names_and_preserve_every_original() {
        let fixture = Folder::new();
        let root = &fixture.root;
        let originals = [
            ("first/Café.txt", "one"),
            ("second/Café.txt", "two"),
            ("out/Café.txt", "untouched"),
            ("out/Café (2).txt", "also untouched"),
        ];
        for (name, content) in originals {
            fs::write(root.join(name), content).unwrap();
        }
        let sources = [r"Q:\Mapping\first\Café.txt", r"Q:\Mapping\second\Café.txt"];
        let from = multi(&sources);
        let to = multi(&[r"Q:\Mapping\out"]);
        unsafe {
            let (code, handle) = invoke(true, BOTH, from.as_ptr().cast(), to.as_ptr().cast());
            assert_eq!(code, 0);
            assert!(!handle.is_null() && handle != UNUSED);
            assert_eq!(handle.cast::<i32>().read_unaligned(), 2);
            for (i, source) in sources.iter().enumerate() {
                let ptr = comctl32::DSA_GetItemPtr(handle, i as i32).cast::<Mapping>();
                assert!(!ptr.is_null());
                let row = ptr.read_unaligned();
                let target = format!(r"Q:\Mapping\out\Café ({}).txt", i + 3);
                assert_eq!(from_wide(row.old.cast()), *source);
                assert_eq!(from_wide(row.new.cast()), target);
                assert_eq!(row.old_chars as usize, source.encode_utf16().count());
                assert_eq!(row.new_chars as usize, target.encode_utf16().count());
                // Tampering with a guest copy cannot transfer ownership.
                addr_of_mut!((*ptr).old).write_unaligned(UNUSED);
            }
            SHFreeNameMappings(handle);
            SHFreeNameMappings(handle);
            assert_eq!(comctl32::DSA_Destroy(handle), FALSE);
        }
        assert_eq!(fs::read(root.join("out/Café (3).txt")).unwrap(), b"one");
        assert_eq!(fs::read(root.join("out/Café (4).txt")).unwrap(), b"two");
        for (name, content) in originals {
            assert_eq!(fs::read_to_string(root.join(name)).unwrap(), content);
        }
    }

    #[test]
    fn a_batch_reserves_case_equivalent_unicode_names_before_creating_them() {
        let fixture = Folder::new();
        let root = &fixture.root;
        fs::write(root.join("first/Été.txt"), b"first").unwrap();
        fs::write(root.join("second/été.TXT"), b"second").unwrap();
        let names = [r"Q:\Mapping\first\Été.txt", r"Q:\Mapping\second\été.TXT"];
        unsafe {
            let (code, handle) = invoke(
                true,
                BOTH,
                multi(&names).as_ptr().cast(),
                multi(&[r"Q:\Mapping\out"]).as_ptr().cast(),
            );
            assert_eq!(code, 0);
            assert!(!handle.is_null() && handle != UNUSED);
            assert_eq!(handle.cast::<i32>().read_unaligned(), 1);
            let row = comctl32::DSA_GetItemPtr(handle, 0)
                .cast::<Mapping>()
                .read_unaligned();
            assert_eq!(from_wide(row.old.cast()), names[1]);
            assert_eq!(from_wide(row.new.cast()), r"Q:\Mapping\out\été (2).TXT");
            SHFreeNameMappings(handle);
        }
        assert_eq!(fs::read(root.join("first/Été.txt")).unwrap(), b"first");
        assert_eq!(fs::read(root.join("second/été.TXT")).unwrap(), b"second");
        assert_eq!(fs::read(root.join("out/Été.txt")).unwrap(), b"first");
        assert_eq!(fs::read(root.join("out/été (2).TXT")).unwrap(), b"second");
    }

    #[test]
    fn ansi_mapping_uses_bytes_and_only_reports_renames_when_requested() {
        let fixture = Folder::new();
        let root = &fixture.root;
        fs::write(root.join("first/Résumé.txt"), b"original").unwrap();
        fs::write(root.join("out/note.txt"), b"existing").unwrap();
        let source = r"Q:\Mapping\first\Résumé.txt";
        let from = format!("{source}\0\0");
        let to = b"Q:\\Mapping\\out\\note.txt\0\0";
        let fresh = b"Q:\\Mapping\\out\\fresh.txt\0\0";
        unsafe {
            let (code, handle) = invoke(false, BOTH, from.as_ptr().cast(), to.as_ptr().cast());
            assert_eq!(code, 0);
            assert!(!handle.is_null() && handle != UNUSED);
            assert_eq!(handle.cast::<i32>().read_unaligned(), 1);
            let row = comctl32::DSA_GetItemPtr(handle, 0)
                .cast::<Mapping>()
                .read_unaligned();
            assert_eq!(from_ansi(row.old.cast()), source);
            assert_eq!(row.old_chars as usize, source.len());
            assert_eq!(from_ansi(row.new.cast()), r"Q:\Mapping\out\note (2).txt");
            SHFreeNameMappings(handle);
            assert_eq!(
                invoke(
                    false,
                    FOF_RENAMEONCOLLISION,
                    from.as_ptr().cast(),
                    to.as_ptr().cast()
                ),
                (0, UNUSED)
            );
            assert_eq!(
                invoke(false, BOTH, from.as_ptr().cast(), fresh.as_ptr().cast()),
                (0, null_mut())
            );
        }
        assert_eq!(fs::read(root.join("out/note.txt")).unwrap(), b"existing");
        for name in [
            "first/Résumé.txt",
            "out/note (2).txt",
            "out/note (3).txt",
            "out/fresh.txt",
        ] {
            assert_eq!(fs::read(root.join(name)).unwrap(), b"original");
        }
    }

    #[test]
    fn multidestination_copy_preserves_a_racing_writer_and_reports_only_completed_mappings() {
        let fixture = Folder::new();
        let root = &fixture.root;
        let originals = [
            ("first/source.txt", "one"),
            ("second/source.txt", "two"),
            ("out/a.txt", "first existing"),
            ("out/b.txt", "second existing"),
        ];
        for (name, content) in originals {
            fs::write(root.join(name), content).unwrap();
        }
        let from = [
            r"Q:\Mapping\first\source.txt",
            r"Q:\Mapping\second\source.txt",
        ];
        let to = [r"Q:\Mapping\out\a.txt", r"Q:\Mapping\out\b.txt"];
        unsafe {
            let jobs = plan_copy(
                from.map(str::to_owned).to_vec(),
                to.map(str::to_owned).to_vec(),
                true,
                true,
            )
            .unwrap();
            // Force a collision after both names have been reserved.
            fs::write(root.join("out/b (2).txt"), b"another writer").unwrap();
            let mut mappings = Mappings::default();
            assert_eq!(
                execute(jobs, BOTH | FOF_MULTIDESTFILES, true, &mut mappings),
                Err(err::ERROR_FILE_EXISTS)
            );
            let handle = mappings.publish();
            assert!(!handle.is_null());
            assert_eq!(handle.cast::<i32>().read_unaligned(), 1);
            assert!(comctl32::DSA_GetItemPtr(handle, 1).is_null());
            let row = comctl32::DSA_GetItemPtr(handle, 0)
                .cast::<Mapping>()
                .read_unaligned();
            assert_eq!(from_wide(row.old.cast()), from[0]);
            assert_eq!(from_wide(row.new.cast()), r"Q:\Mapping\out\a (2).txt");
            SHFreeNameMappings(handle);

            let (code, handle) = invoke(
                true,
                BOTH | FOF_MULTIDESTFILES,
                multi(&from).as_ptr().cast(),
                multi(&to).as_ptr().cast(),
            );
            assert_eq!(code, 0);
            assert!(!handle.is_null() && handle != UNUSED);
            assert_eq!(handle.cast::<i32>().read_unaligned(), 2);
            SHFreeNameMappings(handle);
        }
        assert_eq!(fs::read(root.join("out/a (2).txt")).unwrap(), b"one");
        assert_eq!(
            fs::read(root.join("out/b (2).txt")).unwrap(),
            b"another writer"
        );
        assert_eq!(fs::read(root.join("out/a (3).txt")).unwrap(), b"one");
        assert_eq!(fs::read(root.join("out/b (3).txt")).unwrap(), b"two");
        for (name, content) in originals {
            assert_eq!(fs::read_to_string(root.join(name)).unwrap(), content);
        }
    }

    #[test]
    fn invalid_destination_and_unsupported_requests_leave_no_copies() {
        let fixture = Folder::new();
        let root = &fixture.root;
        fs::write(root.join("first/file"), b"contents").unwrap();
        fs::write(root.join("out/file"), b"keep").unwrap();
        std::os::unix::fs::symlink(root.join("second"), root.join("link")).unwrap();
        let source = r"Q:\Mapping\first\file";
        let good = multi(&[source]);
        let out = multi(&[r"Q:\Mapping\out"]);
        unsafe {
            for (extra, input, expected) in [
                (FOF_ALLOWUNDO, good.clone(), err::ERROR_NOT_SUPPORTED),
                (FOF_SIMPLEPROGRESS, good.clone(), err::ERROR_NOT_SUPPORTED),
                (0, multi(&[r"Q:\Mapping\first"]), err::ERROR_NOT_SUPPORTED),
                (0, multi(&[r"Q:\Mapping\first\*"]), err::ERROR_NOT_SUPPORTED),
                (0, multi(&[r"Q:\Mapping\COM¹.txt"]), DE_INVALIDFILES),
                (
                    0,
                    multi(&[source, r"Q:\Mapping\first\absent"]),
                    err::ERROR_FILE_NOT_FOUND,
                ),
                (
                    FOF_MULTIDESTFILES,
                    multi(&[source, source]),
                    DE_MANYSRC1DEST,
                ),
            ] {
                assert_eq!(
                    invoke(
                        true,
                        BOTH | extra,
                        input.as_ptr().cast(),
                        out.as_ptr().cast()
                    ),
                    (expected, null_mut())
                );
            }
            assert_eq!(
                invoke(true, BOTH, usize::MAX as LPCVOID, out.as_ptr().cast()),
                (err::ERROR_NOACCESS, null_mut())
            );
            let short = crate::heap::alloc(4, false);
            assert!(!short.is_null());
            short
                .cast::<u8>()
                .copy_from_nonoverlapping(b"abc\0".as_ptr(), 4);
            assert_eq!(files(short.cast(), false), Err(err::ERROR_NOACCESS));
            assert_eq!(
                file_operation(short.cast(), true),
                Some(err::ERROR_NOACCESS as i32)
            );
            assert!(crate::heap::free(short));
            let through_link = multi(&[r"Q:\Mapping\link\new.txt"]);
            assert_eq!(
                invoke(
                    true,
                    BOTH,
                    good.as_ptr().cast(),
                    through_link.as_ptr().cast()
                ),
                (err::ERROR_ACCESS_DENIED, null_mut())
            );
            let _restore = crate::path::tests::snapshot_protected_native_for_test();
            crate::path::protect_native_subtree(&root.join("out"));
            assert_eq!(
                invoke(true, BOTH, good.as_ptr().cast(), out.as_ptr().cast()),
                (err::ERROR_ACCESS_DENIED, null_mut())
            );
        }
        assert_eq!(fs::read(root.join("first/file")).unwrap(), b"contents");
        assert_eq!(fs::read(root.join("out/file")).unwrap(), b"keep");
        assert_eq!(fs::read_dir(root.join("out")).unwrap().count(), 1);
        assert_eq!(fs::read_dir(root.join("second")).unwrap().count(), 0);
    }
}
