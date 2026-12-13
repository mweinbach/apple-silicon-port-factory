//! Local DbgHelp paths. Adapted from Wine 12.0-rc2 dlls/dbghelp/path.c,
//! Copyright (C) 2004, 2008 Eric Pouech. LGPL-2.1-or-later.
//!
//! The Win32 VFS owns enumeration, directory creation and file handles.
//! Only uncompressed files in guest directories and local symbol stores
//! are eligible. Never use a remote provider, file.ptr or native process path.

use super::callbacks::callable;
use super::file_index::{index_key, read_index, FileIndex};
use crate::kernel32::{file, memory::inaccessible, threads::CloseHandle};
use crate::types::*;
use crate::{path, strings, teb};
use std::path::PathBuf;
use std::ptr::{null, null_mut};

const MAX_PATH: usize = 260;
// The output parameters in the WinSDK DbgHelp.h accept MAX_PATH + 1.
const PATH_CAP: usize = MAX_PATH + 1;
const MAX_SEARCH_PATH: usize = 32_768;
const MAX_DEPTH: usize = 32;
const ERROR_FILENAME_EXCED_RANGE: u32 = 206;
const ERROR_CANCELLED: u32 = 1223;
const SYMOPT_EXACT_SYMBOLS: u32 = 0x400;
const SSRVOPT_DWORD: u32 = 2;
const SSRVOPT_DWORDPTR: u32 = 4;
const SSRVOPT_GUIDPTR: u32 = 8;

type Result<T> = std::result::Result<T, u32>;

fn finish<T>(result: Result<T>, failure: T) -> T {
    result.unwrap_or_else(|error| {
        teb::set_last_error(error);
        failure
    })
}

fn check_optional_callback(callback: LPCVOID) -> Result<()> {
    if !callback.is_null() && !callable(callback) {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    Ok(())
}

/// The runtime's ANSI code page is UTF-8. Count bytes for A and WCHARs for W.
/// Stage the complete result before touching an output that may alias an input.
pub(crate) trait Unit: Copy {
    unsafe fn read(ptr: *const Self, cap: usize) -> Result<String>;
    fn encode(text: &str) -> Vec<Self>;

    unsafe fn input(ptr: *const Self) -> Result<String> {
        let name = Self::read(ptr, PATH_CAP)?;
        if name.is_empty() {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        Ok(name)
    }

    fn output(text: &str) -> Result<Vec<Self>> {
        let buf = Self::encode(text);
        if buf.len() > PATH_CAP {
            return Err(ERROR_FILENAME_EXCED_RANGE);
        }
        Ok(buf)
    }
}

// A valid terminator can sit immediately before a guard page. Only the
// accessible prefix needs to be readable, including for odd WCHAR pointers.
pub(super) fn read_limit<T: Unit>(ptr: *const T, cap: usize) -> usize {
    if ptr.is_null() {
        return cap;
    }
    let width = std::mem::size_of::<T>();
    let start = ptr as usize;
    let Some(len) = cap.checked_mul(width) else { return 0 };
    inaccessible(start, len, false).map_or(cap, |end| end.saturating_sub(start) / width)
}

impl Unit for u8 {
    unsafe fn read(ptr: LPCSTR, cap: usize) -> Result<String> {
        let limit = read_limit(ptr, cap);
        let bytes = strings::read_ansi_bytes_z(ptr, limit);
        if bytes.len() == limit {
            return Err(if limit < cap { err::ERROR_INVALID_PARAMETER } else { ERROR_FILENAME_EXCED_RANGE });
        }
        String::from_utf8(bytes).map_err(|_| err::ERROR_NO_UNICODE_TRANSLATION)
    }

    fn encode(text: &str) -> Vec<Self> {
        let mut buf = text.as_bytes().to_vec();
        buf.push(0);
        buf
    }
}

impl Unit for u16 {
    unsafe fn read(ptr: LPCWSTR, cap: usize) -> Result<String> {
        let limit = read_limit(ptr, cap);
        let units = strings::read_wide_units_z(ptr, limit);
        if units.len() == limit {
            return Err(if limit < cap { err::ERROR_INVALID_PARAMETER } else { ERROR_FILENAME_EXCED_RANGE });
        }
        String::from_utf16(&units).map_err(|_| err::ERROR_NO_UNICODE_TRANSLATION)
    }

    fn encode(text: &str) -> Vec<Self> {
        strings::to_wide_z(text)
    }
}

pub(super) unsafe fn write_path<T: Unit>(dst: *mut T, buf: &[T]) {
    if !dst.is_null() {
        std::ptr::copy_nonoverlapping(buf.as_ptr().cast::<u8>(), dst.cast(), std::mem::size_of_val(buf));
    }
}

unsafe fn output_path<T: Unit>(dst: *mut T, buf: &[T]) -> Result<()> {
    if !dst.is_null() && inaccessible(dst as usize, std::mem::size_of_val(buf), true).is_some() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    write_path(dst, buf);
    Ok(())
}

pub(super) fn session_path(process: HANDLE) -> Result<String> {
    // A callback can change the search path or clean up its own session.
    super::sym_table()
        .lock()
        .unwrap()
        .get(&super::proc_key(process))
        .map(|state| state.search_path.clone())
        .ok_or(err::ERROR_INVALID_HANDLE)
}

pub(super) fn join(dir: &str, name: &str) -> String {
    let sep = if dir.ends_with(['\\', '/']) { "" } else { "\\" };
    format!("{dir}{sep}{name}")
}

/// Wine tests/path.c checks each symbol root, its extension directory,
/// and symbols\<extension> in order, before the adjacent image folder.
pub(super) fn symbol_candidates<'a>(
    image: &'a str,
    search: &'a str,
    leaf: &'a str,
    identity: Option<Identity>,
    adjacent: bool,
) -> impl Iterator<Item = String> + 'a {
    let (parent, filename) = image.rsplit_once('\\').unwrap_or(("", image));
    let extension = filename.rsplit_once('.').map(|(_, e)| e).filter(|e| !e.is_empty());
    let mut visited = std::collections::HashSet::new();
    search
        .split(';')
        .filter(|dir| !dir.is_empty())
        .flat_map(move |dir| match store_root(dir) {
            Ok(root) => [identity.and_then(|id| id.in_store(&root, leaf).ok()), None, None],
            Err(_) if dir.contains('*') || dir.contains("://") => [None, None, None],
            _ => [
                Some(join(dir, leaf)),
                extension.map(|ext| join(dir, &format!(r"{ext}\{leaf}"))),
                extension.map(|ext| join(dir, &format!(r"symbols\{ext}\{leaf}"))),
            ],
        })
        .flatten()
        .chain((adjacent && !parent.is_empty()).then(move || join(parent, leaf)))
        .filter_map(move |candidate| {
            let full = absolute_local(&candidate).ok()?;
            visited.insert(full.to_ascii_lowercase()).then_some(full)
        })
}

// Do not reinterpret DOS devices (including devices with extensions) as
// regular guest files or directories. Win32 also reserves superscript
// digits 1, 2 and 3 for the COM and LPT aliases.
pub(super) fn local_component(name: &str) -> Result<()> {
    if name.is_empty()
        || name.ends_with(['.', ' '])
        || name.contains(['\\', '/', ':', '?', '*', '|', '"', '<', '>'])
        || name.bytes().any(|b| b < 32)
    {
        return Err(err::ERROR_INVALID_NAME);
    }
    let stem = name.split('.').next().unwrap_or_default().trim_end_matches(' ').to_ascii_uppercase();
    let numbered = stem.strip_prefix("COM").or_else(|| stem.strip_prefix("LPT"));
    if matches!(stem.as_str(), "CON" | "CONIN$" | "CONOUT$" | "NUL" | "AUX" | "PRN")
        || matches!(numbered, Some("1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"))
    {
        return Err(err::ERROR_INVALID_NAME);
    }
    Ok(())
}

pub(crate) fn absolute_local(name: &str) -> Result<String> {
    let name = name.replace('/', "\\");
    if name.is_empty()
        || path::is_unc_path(&name)
        || path::is_volume_guid_path(&name)
        || name.starts_with(r"\\.\")
        || name.starts_with(r"\??\")
        || name.get(..8).is_some_and(|s| s.eq_ignore_ascii_case(r"\Device\"))
    {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    let full = path::absolute(&name);
    if !matches!(full.as_bytes(), [drive, b':', b'\\', ..] if drive.is_ascii_alphabetic()) {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    // In particular, don't reinterpret a server specification or an ADS as
    // a host filename. Avoid a second environment expansion during VFS lookup.
    if full.matches('%').count() > 1 {
        return Err(err::ERROR_INVALID_NAME);
    }
    if full.encode_utf16().count() >= PATH_CAP {
        return Err(ERROR_FILENAME_EXCED_RANGE);
    }
    for component in full[3..].split('\\').filter(|s| !s.is_empty()) {
        local_component(component)?;
    }
    Ok(full)
}

#[derive(Clone, Copy, PartialEq)]
enum Target {
    Directory,
    File,
    CreateDirectories,
}

fn mount_for(full: &str) -> Result<(String, PathBuf)> {
    path::list_mounts()
        .into_iter()
        .find(|(prefix, _)| {
            full.get(..prefix.len()).is_some_and(|p| p.eq_ignore_ascii_case(prefix))
                && matches!(full.as_bytes().get(prefix.len()), None | Some(b'\\'))
        })
        .ok_or(err::ERROR_PATH_NOT_FOUND)
}

/// Check each mapped component before descending. FindFirstFileW gets its
/// attributes from metadata that follows links, so the reparse bit alone
/// cannot exclude a directory loop or a link out of a mounted guest tree.
fn check_local(full: &str, target: Target) -> Result<PathBuf> {
    let (prefix, base) = mount_for(full)?;
    if !base.is_absolute()
        || base.parent().is_none()
        || base.canonicalize().map_err(|_| err::ERROR_PATH_NOT_FOUND)?.parent().is_none()
    {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    let mut current = full[..prefix.len().max(3)].to_owned();
    let rest = &full[current.len()..];
    for part in std::iter::once("").chain(rest.split('\\').filter(|s| !s.is_empty())) {
        if !part.is_empty() {
            current = join(&current, part);
        }
        let host = file::host_path(&current)?;
        if !host.starts_with(&base) {
            return Err(err::ERROR_ACCESS_DENIED);
        }
        let want_file = target == Target::File && current == full;
        let mut attrs = std::fs::symlink_metadata(&host);
        if target == Target::CreateDirectories
            && !part.is_empty()
            && attrs.as_ref().is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
        {
            let wide = strings::to_wide_z(&current);
            if unsafe { file::CreateDirectoryW(wide.as_ptr(), null_mut()) } == FALSE
                && teb::last_error() != err::ERROR_ALREADY_EXISTS
            {
                return Err(teb::last_error());
            }
            attrs = std::fs::symlink_metadata(&host);
        }
        let attrs = attrs.map_err(|e| {
            if !want_file && e.kind() == std::io::ErrorKind::NotFound {
                err::ERROR_PATH_NOT_FOUND
            } else {
                errno_to_win32(e.raw_os_error().unwrap_or_default())
            }
        })?;
        if attrs.is_symlink() || (want_file && !attrs.is_file()) {
            return Err(err::ERROR_ACCESS_DENIED);
        }
        if !want_file && !attrs.is_dir() {
            return Err(if target == Target::CreateDirectories && current == full {
                err::ERROR_ALREADY_EXISTS
            } else {
                err::ERROR_PATH_NOT_FOUND
            });
        }
        if current == full {
            return Ok(host);
        }
    }
    Err(err::ERROR_PATH_NOT_FOUND)
}

pub(crate) fn local_file(name: &str) -> Result<PathBuf> {
    check_local(&absolute_local(name)?, Target::File)
}

// Validate a completed open against the guest mount again. O_NOFOLLOW
// only checks the final component, and a caller's borrowed handle may
// still refer to a file which has since been replaced or remounted.
pub(crate) fn local_metadata(file: &std::fs::File, name: &str) -> Result<std::fs::Metadata> {
    use std::os::unix::fs::MetadataExt;
    let error = |e: std::io::Error| errno_to_win32(e.raw_os_error().unwrap_or_default());
    let leaf = std::fs::symlink_metadata(local_file(name)?).map_err(error)?;
    let opened = file.metadata().map_err(error)?;
    if !leaf.is_file() || (leaf.dev(), leaf.ino()) != (opened.dev(), opened.ino()) {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    Ok(opened)
}

pub(super) fn local_directory(name: &str) -> Result<PathBuf> {
    check_local(&absolute_local(name)?, Target::Directory)
}

// Require literal drive paths for symbol-store inputs. In particular,
// reject parent components before the VFS can normalize them away.
pub(super) fn explicit_local(name: &str) -> Result<String> {
    if !matches!(name.as_bytes(), [c, b':', b'\\' | b'/', ..] if c.is_ascii_alphabetic())
        || name.contains(['%', ';'])
    {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    for part in name[3..].split(['\\', '/']).filter(|s| !s.is_empty()) {
        local_component(part)?;
    }
    absolute_local(name)
}

pub(super) fn store_root(element: &str) -> Result<String> {
    let tagged = element.get(..4).is_some_and(|s| s.eq_ignore_ascii_case("srv*"));
    let name = if tagged { &element[4..] } else { element };
    if name.contains('*') || name.contains("://") {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    let root = explicit_local(name)?;
    if tagged {
        local_directory(&root)?;
    } else {
        // A plain symbol path is a store only with the root marker.
        store_file(&root, "pingme.txt")?;
    }
    Ok(root)
}

/// A store marker or supplement must stay below its selected directory.
/// Reject even a valid nested mount before resolving its backing files.
pub(super) fn store_file(root: &str, suffix: &str) -> Result<String> {
    let root = absolute_local(root)?;
    if suffix.contains('%') {
        return Err(err::ERROR_INVALID_NAME);
    }
    for part in suffix.split('\\') {
        local_component(part)?;
    }
    let path = absolute_local(&join(&root, suffix))?;
    if mount_for(&path)?.0.len() > root.len() {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    let dir = local_directory(&root)?;
    if !local_file(&path)?.starts_with(dir) {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    Ok(path)
}

/// Publish a new symbol file under an existing local root. Exclusive
/// CREATE_NEW keeps an existing file intact. An unsuccessful final image
/// edit retires only the descriptor we created, even after a path change.
pub(crate) fn create_symbol_file(
    root: &str,
    name: &str,
    data: &[u8],
    finalize: impl FnOnce() -> Result<()>,
) -> Result<()> {
    use std::os::unix::fs::{FileExt, MetadataExt};
    let root = absolute_local(root)?;
    let name = absolute_local(name)?;
    let directory = name.rsplit_once('\\').ok_or(err::ERROR_INVALID_NAME)?.0;
    let parent = local_directory(&root)?;
    let boundary = root.trim_end_matches('\\');
    if !name.strip_prefix(boundary).is_some_and(|suffix| suffix.starts_with('\\'))
        || mount_for(&name)?.0.len() > root.len()
        || !check_local(&absolute_local(&format!("{directory}\\"))?, Target::CreateDirectories)?
            .starts_with(&parent)
    {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    let wide = strings::to_wide_z(&name);
    let handle = unsafe {
        // GENERIC_READ | GENERIC_WRITE | DELETE, no sharing, CREATE_NEW.
        file::CreateFileW(wide.as_ptr(), 0xc001_0000, 0, null_mut(), 1,
            file::FILE_ATTRIBUTE_NORMAL, null_mut())
    };
    if handle == INVALID_HANDLE_VALUE {
        return Err(teb::last_error());
    }
    let result = (|| {
        let object = file::get_file(handle).ok_or(err::ERROR_INVALID_HANDLE)?;
        let meta = local_metadata(object.file(), &name)?;
        if object.kind != file::FileKind::Disk || meta.len() != 0 || meta.nlink() != 1
            || object.host_path.as_ref().is_none_or(|p| !p.starts_with(&parent))
        {
            return Err(err::ERROR_ACCESS_DENIED);
        }
        let io_error = |error: std::io::Error| errno_to_win32(error.raw_os_error().unwrap_or_default());
        object.file().write_all_at(data, 0).map_err(io_error)?;
        if unsafe { file::FlushFileBuffers(handle) } == FALSE {
            return Err(teb::last_error());
        }
        if local_metadata(object.file(), &name)?.len() != data.len() as u64 {
            return Err(err::ERROR_SHARING_VIOLATION);
        }
        finalize()
    })();
    let last = teb::last_error();
    unsafe {
        if result.is_err() && file::SetFileInformationByHandle(handle, 4, &1, 1) == FALSE {
            log::warn!("DbgHelp could not mark a failed symbol-file write for removal");
        }
        CloseHandle(handle);
    }
    teb::set_last_error(last);
    result
}

pub unsafe extern "win64" fn MakeSureDirectoryPathExists(name: LPCSTR) -> BOOL {
    let ensure = || -> Result<BOOL> {
        let raw = u8::input(name)?;
        // A component without a following separator is the file name.
        if let Some(last) = raw.rfind(['\\', '/']) {
            let dir = absolute_local(&raw[..=last])?;
            check_local(&dir, Target::CreateDirectories)?;
        }
        if teb::last_error() == err::ERROR_ALREADY_EXISTS {
            teb::set_last_error(err::ERROR_SUCCESS);
        }
        Ok(TRUE)
    };
    finish(ensure(), FALSE)
}

struct FindHandle(HANDLE);
impl Drop for FindHandle {
    fn drop(&mut self) {
        unsafe {
            file::FindClose(self.0);
        }
    }
}

unsafe fn walk(
    dir: &str,
    pattern: &[u16],
    process: HANDLE,
    depth: usize,
    accept: &mut impl FnMut(&str) -> Result<bool>,
) -> Result<bool> {
    if !process.is_null() && super::cancel_symbol_search(process, dir) {
        return Err(ERROR_CANCELLED);
    }
    check_local(dir, Target::Directory)?;
    let mask = strings::to_wide_z(&join(dir, "*.*"));
    // WIN32_FIND_DATAW contains cFileName[MAX_PATH] at byte offset 44.
    let mut data = [0u8; 592];
    let h = file::FindFirstFileW(mask.as_ptr(), data.as_mut_ptr());
    if h == INVALID_HANDLE_VALUE {
        return Err(teb::last_error());
    }
    let _guard = FindHandle(h);
    loop {
        let attrs = data.as_ptr().cast::<u32>().read_unaligned();
        let name = strings::read_wide_z(data.as_ptr().add(44).cast(), MAX_PATH);
        if !matches!(name.as_str(), "" | "." | "..")
            && !name.contains(['/', '\\'])
            && attrs & file::FILE_ATTRIBUTE_REPARSE_POINT == 0
        {
            let candidate = join(dir, &name);
            if attrs & file::FILE_ATTRIBUTE_DIRECTORY != 0 {
                if depth < MAX_DEPTH && absolute_local(&candidate).as_deref() == Ok(candidate.as_str()) {
                    match walk(&candidate, pattern, process, depth + 1, accept) {
                        Ok(true) => return Ok(true),
                        Err(error @ (ERROR_CANCELLED | err::ERROR_INVALID_PARAMETER)) => return Err(error),
                        _ => {}
                    }
                }
            } else if super::SymMatchFileNameW(
                strings::to_wide_z(&candidate).as_ptr(),
                pattern.as_ptr(),
                null_mut(),
                null_mut(),
            ) != FALSE
                && absolute_local(&candidate)? == candidate
                && check_local(&candidate, Target::File).is_ok()
                && accept(&candidate)?
            {
                return Ok(true);
            }
        }
        if file::FindNextFileW(h, data.as_mut_ptr()) == FALSE {
            return match teb::last_error() {
                err::ERROR_NO_MORE_FILES => Ok(false),
                error => Err(error),
            };
        }
    }
}

unsafe fn tree<T: Unit>(
    process: HANDLE,
    root: *const T,
    file: *const T,
    out: *mut T,
    callback: LPCVOID,
    context: LPVOID,
    output_required: bool,
) -> Result<BOOL> {
    if output_required && out.is_null() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    check_optional_callback(callback)?;
    if !process.is_null() {
        session_path(process)?;
    }
    let dir = absolute_local(&T::input(root)?)?;
    let pattern = strings::to_wide_z(&T::input(file)?);
    let depth = dir[3..].split('\\').filter(|s| !s.is_empty()).count();
    if depth > MAX_DEPTH {
        return Err(ERROR_FILENAME_EXCED_RANGE);
    }
    let found = walk(&dir, &pattern, process, depth, &mut |candidate| {
        check_optional_callback(callback)?;
        let name = T::output(candidate)?;
        // EnumDirTree leaves the last match even if all callbacks decline it.
        // SearchTreeForFile only gets here on success.
        output_path(out, &name)?;
        Ok(callback.is_null()
            || crate::call_guest8(callback as usize, name.as_ptr() as u64, context as u64, 0, 0, 0, 0, 0, 0)
                as BOOL
                != FALSE)
    })?;
    found.then_some(TRUE).ok_or(err::ERROR_FILE_NOT_FOUND)
}

pub unsafe extern "win64" fn SearchTreeForFile(root: LPCSTR, file: LPCSTR, out: LPSTR) -> BOOL {
    finish(tree(null_mut(), root, file, out, null(), null_mut(), true), FALSE)
}

pub unsafe extern "win64" fn SearchTreeForFileW(root: LPCWSTR, file: LPCWSTR, out: LPWSTR) -> BOOL {
    finish(tree(null_mut(), root, file, out, null(), null_mut(), true), FALSE)
}

pub unsafe extern "win64" fn EnumDirTree(
    process: HANDLE,
    root: LPCSTR,
    file: LPCSTR,
    out: LPSTR,
    callback: LPCVOID,
    context: LPVOID,
) -> BOOL {
    finish(tree(process, root, file, out, callback, context, false), FALSE)
}

pub unsafe extern "win64" fn EnumDirTreeW(
    process: HANDLE,
    root: LPCWSTR,
    file: LPCWSTR,
    out: LPWSTR,
    callback: LPCVOID,
    context: LPVOID,
) -> BOOL {
    finish(tree(process, root, file, out, callback, context, false), FALSE)
}

#[derive(Clone, Copy)]
pub(super) enum Identity {
    Signature(u32, u32),
    Guid([u8; 16], u32),
}

impl Identity {
    pub(super) fn pdb(guid: [u8; 16], sig: u32, age: u32) -> Option<Self> {
        if guid != [0; 16] {
            Some(Self::Guid(guid, age))
        } else {
            (sig != 0).then_some(Self::Signature(sig, age))
        }
    }

    fn key(self) -> String {
        // PE/DBG timestamp and size use the same representation as legacy
        // PDB signature and age. Keep GUID byte order in one shared encoder.
        let record = match self {
            Self::Signature(timestamp, size) => FileIndex { timestamp, size, ..Default::default() },
            Self::Guid(guid, age) => FileIndex { guid, age, is_pdb: true, ..Default::default() },
        };
        index_key(&record)
    }

    fn requested(id: LPVOID, two: u32, three: u32, flags: u32, needed: bool) -> Result<Option<Self>> {
        if !matches!(flags, 0 | SSRVOPT_DWORD | SSRVOPT_DWORDPTR | SSRVOPT_GUIDPTR) {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        // For local directories, Wine's tests exercise application-side
        // validation. Microsoft specifies built-in checking only in exact mode.
        if !needed {
            return Ok(None);
        }
        if three != 0 {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        let read = |bytes: &mut [u8]| {
            if inaccessible(id as usize, bytes.len(), false).is_some() {
                return Err(err::ERROR_INVALID_PARAMETER);
            }
            crate::crash::safe_read(id as u64, bytes).then_some(()).ok_or(err::ERROR_INVALID_PARAMETER)
        };
        match flags {
            0 if id.is_null() && two == 0 => Ok(None),
            SSRVOPT_DWORD => Ok(Some(Self::Signature(id as usize as u32, two))),
            SSRVOPT_DWORDPTR => {
                let mut value = [0; 4];
                read(&mut value)?;
                Ok(Some(Self::Signature(u32::from_le_bytes(value), two)))
            }
            SSRVOPT_GUIDPTR => {
                let mut guid = [0; 16];
                read(&mut guid)?;
                Ok(Some(Self::Guid(guid, two)))
            }
            _ => Err(err::ERROR_INVALID_PARAMETER),
        }
    }

    fn matches(&self, file: &str) -> bool {
        let Ok(index) = read_index(file) else {
            return false;
        };
        match self {
            Self::Guid(id, age) => {
                index.is_pdb && !index.legacy_pdb && index.guid == *id && index.age == *age
            }
            Self::Signature(sig, age) if index.is_pdb => {
                index.legacy_pdb && index.sig == *sig && index.age == *age
            }
            Self::Signature(time, size) => index.timestamp == *time && index.size == *size,
        }
    }

    fn in_store(self, root: &str, leaf: &str) -> Result<String> {
        local_component(leaf)?;
        let key = self.key();
        // Microsoft "Symbol Store Folder Tree" uses the first two filename
        // characters as a tier only in the presence of index2.txt.
        let suffix = match store_file(root, "index2.txt") {
            Ok(_) => {
                let tier: String = leaf.chars().take(2).collect();
                format!(r"{tier}\{leaf}\{key}\{leaf}")
            }
            Err(err::ERROR_FILE_NOT_FOUND) => format!(r"{leaf}\{key}\{leaf}"),
            Err(error) => return Err(error),
        };
        // Never infer a match from directory names. Verify even when a
        // caller permits loose ordinary-directory symbol matching.
        let file = store_file(root, &suffix)?;
        self.matches(&file).then_some(file).ok_or(err::ERROR_FILE_NOT_FOUND)
    }
}

unsafe fn find_in_path<T: Unit>(
    process: HANDLE,
    search: *const T,
    file: *const T,
    id: LPVOID,
    two: u32,
    three: u32,
    flags: u32,
    out: *mut T,
    callback: LPCVOID,
    context: LPVOID,
) -> Result<BOOL> {
    if out.is_null() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    check_optional_callback(callback)?;
    let session = session_path(process)?;
    let paths = if search.is_null() { session } else { T::read(search, MAX_SEARCH_PATH)? };
    let input = T::input(file)?;
    let leaf = input.rsplit(['\\', '/']).next().unwrap_or_default();
    local_component(leaf)?;
    let exact = super::SymGetOptions() & SYMOPT_EXACT_SYMBOLS != 0;
    let dirs: Vec<_> =
        paths.split(';').filter(|s| !s.is_empty()).map(|dir| (dir, store_root(dir).ok())).collect();
    let keyed = dirs.iter().any(|(_, store)| store.is_some());
    let identity = Identity::requested(id, two, three, flags, exact || keyed)?;
    let mut failure = err::ERROR_FILE_NOT_FOUND;
    // An exact VFS lookup avoids enumerating every entry in a symbol store.
    // A parent directory from FileName is intentionally never considered.
    for (dir, store) in dirs {
        let candidate = if let Some(root) = &store {
            let Some(identity) = identity else { continue };
            identity.in_store(root, leaf)
        } else {
            absolute_local(&join(dir, leaf))
        };
        let candidate = match candidate {
            Ok(name) => name,
            Err(ERROR_FILENAME_EXCED_RANGE) => {
                failure = ERROR_FILENAME_EXCED_RANGE;
                continue;
            }
            Err(_) => continue,
        };
        if store.is_none()
            && (check_local(&candidate, Target::File).is_err()
                || (exact && identity.is_some_and(|wanted| !wanted.matches(&candidate))))
        {
            continue;
        }
        let name = T::output(&candidate)?;
        // SymFindFileInPath uses the opposite polarity from EnumDirTree.
        check_optional_callback(callback)?;
        if !callback.is_null()
            && crate::call_guest8(callback as usize, name.as_ptr() as u64, context as u64, 0, 0, 0, 0, 0, 0)
                as BOOL
                != FALSE
        {
            continue;
        }
        output_path(out, &name)?;
        return Ok(TRUE);
    }
    Err(failure)
}

pub unsafe extern "win64" fn SymFindFileInPath(
    process: HANDLE,
    search: LPCSTR,
    file: LPCSTR,
    id: LPVOID,
    two: u32,
    three: u32,
    flags: u32,
    out: LPSTR,
    callback: LPCVOID,
    context: LPVOID,
) -> BOOL {
    finish(find_in_path(process, search, file, id, two, three, flags, out, callback, context), FALSE)
}

pub unsafe extern "win64" fn SymFindFileInPathW(
    process: HANDLE,
    search: LPCWSTR,
    file: LPCWSTR,
    id: LPVOID,
    two: u32,
    three: u32,
    flags: u32,
    out: LPWSTR,
    callback: LPCVOID,
    context: LPVOID,
) -> BOOL {
    finish(find_in_path(process, search, file, id, two, three, flags, out, callback, context), FALSE)
}

// Microsoft WinSDK um/DbgHelp.h and um/ImageHlp.h's compatibility section:
// neither legacy entry point has callback arguments. Wine 12's .spec leaves
// them as stubs and its FindFileInPath prototype incorrectly adds two slots.
pub unsafe extern "win64" fn FindFileInPath(
    process: HANDLE,
    search: LPCSTR,
    file: LPCSTR,
    id: LPVOID,
    two: u32,
    three: u32,
    flags: u32,
    out: LPSTR,
) -> BOOL {
    SymFindFileInPath(process, search, file, id, two, three, flags, out, null(), null_mut())
}

pub unsafe extern "win64" fn FindFileInSearchPath(
    process: HANDLE,
    search: LPCSTR,
    file: LPCSTR,
    one: u32,
    two: u32,
    three: u32,
    out: LPSTR,
) -> BOOL {
    FindFileInPath(process, search, file, one as usize as LPVOID, two, three, SSRVOPT_DWORD, out)
}

#[derive(Clone, Copy, PartialEq)]
enum Search {
    Image,
    Debug,
    DebugEx,
}

enum Locations<T> {
    Paths(*const T),
    Session(HANDLE),
}

unsafe fn open_checked<T: Unit>(
    path: &str,
    out: *mut T,
    callback: LPCVOID,
    context: LPVOID,
) -> Result<Option<HANDLE>> {
    check_local(path, Target::File)?;
    let name = T::output(path)?;
    let wide = strings::to_wide_z(path);
    let file = file::CreateFileW(
        wide.as_ptr(),
        0x8000_0000,
        1,
        null_mut(),
        3,
        file::FILE_ATTRIBUTE_NORMAL,
        null_mut(),
    );
    if file == INVALID_HANDLE_VALUE {
        return Err(teb::last_error());
    }
    let original = file::get_file(file).ok_or(err::ERROR_INVALID_HANDLE)?;
    if let Err(error) = local_metadata(original.file(), path) {
        CloseHandle(file);
        return Err(error);
    }
    if !callback.is_null() {
        if !callable(callback) {
            CloseHandle(file);
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        let valid = crate::call_guest8(
            callback as usize,
            file as u64,
            name.as_ptr() as u64,
            context as u64,
            0,
            0,
            0,
            0,
            0,
        ) as BOOL;
        // The callback borrows this handle. Never close or return a recycled
        // object if the callback closed it and opened something else.
        if !file::get_file(file).is_some_and(|live| std::sync::Arc::ptr_eq(&live, &original)) {
            return Err(err::ERROR_INVALID_HANDLE);
        }
        if valid == FALSE {
            CloseHandle(file);
            return Ok(None);
        }
    }
    if let Err(error) = output_path(out, &name) {
        CloseHandle(file);
        return Err(error);
    }
    Ok(Some(file))
}

unsafe fn find_open<T: Unit>(
    kind: Search,
    locations: Locations<T>,
    file: *const T,
    out: *mut T,
    callback: LPCVOID,
    context: LPVOID,
) -> Result<HANDLE> {
    if out.is_null() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    check_optional_callback(callback)?;
    let paths = match locations {
        Locations::Paths(p) => {
            let supplied = T::read(p, MAX_SEARCH_PATH)?;
            // Match SearchPath's process-local order, while retaining the
            // guest mount checks for every candidate before it is opened.
            if supplied.is_empty() {
                file::default_search_path()
            } else {
                supplied
            }
        }
        Locations::Session(process) => session_path(process)?,
    };
    let name = T::input(file)?.replace('/', "\\");
    let leaf = name.rsplit('\\').next().unwrap_or_default();
    if leaf.is_empty() || path::is_unc_path(&name) || path::device_name(&name).is_some() {
        return Err(err::ERROR_INVALID_NAME);
    }
    let explicit = name.starts_with('\\')
        || name.as_bytes().get(1) == Some(&b':')
        || name.starts_with(".\\")
        || name.starts_with("..\\");
    let mut first = None;
    let mut last = None;
    let mut suffixes = Vec::new();
    match kind {
        Search::Image if explicit => first = Some(name.clone()),
        Search::Image => suffixes.push(name.clone()),
        Search::Debug => {
            first = Some(name.clone());
            suffixes.push(leaf.to_string());
        }
        Search::DebugEx => {
            let (stem, ext) = leaf.rsplit_once('.').unwrap_or((leaf, ""));
            if ext.eq_ignore_ascii_case("dbg") {
                if explicit {
                    first = Some(name.clone());
                } else if name != leaf {
                    suffixes.push(name.clone());
                }
                suffixes.push(leaf.to_string());
            } else {
                // FindDebugInfoFileEx's documented separate-debug layout.
                let dbg = format!("{stem}.dbg");
                if !ext.is_empty() {
                    suffixes.push(format!(r"Symbols\{ext}\{dbg}"));
                    suffixes.push(format!(r"{ext}\{dbg}"));
                }
                last = Some(format!("{}{dbg}", &name[..name.len() - leaf.len()]));
                suffixes.push(dbg);
            }
        }
    }

    let mut visited = std::collections::HashSet::new();
    let mut failure = err::ERROR_FILE_NOT_FOUND;
    let candidates = first
        .into_iter()
        .chain(
            paths
                .split(';')
                .filter(|dir| !dir.is_empty())
                .flat_map(|dir| suffixes.iter().map(move |suffix| join(dir, suffix))),
        )
        .chain(last);
    for candidate in candidates {
        let full = match absolute_local(&candidate) {
            Ok(full) => full,
            Err(error) => {
                failure = error;
                continue;
            }
        };
        if !visited.insert(full.to_ascii_uppercase()) {
            continue;
        }
        match open_checked(&full, out, callback, context) {
            Ok(Some(handle)) => return Ok(handle),
            Err(error @ (err::ERROR_INVALID_HANDLE | err::ERROR_INVALID_PARAMETER)) => return Err(error),
            Ok(None) | Err(err::ERROR_FILE_NOT_FOUND | err::ERROR_PATH_NOT_FOUND) => {
                failure = err::ERROR_FILE_NOT_FOUND;
            }
            Err(error) => failure = error,
        }
    }
    Err(failure)
}

pub unsafe extern "win64" fn FindExecutableImage(name: LPCSTR, paths: LPCSTR, out: LPSTR) -> HANDLE {
    FindExecutableImageEx(name, paths, out, null(), null_mut())
}

pub unsafe extern "win64" fn FindExecutableImageEx(
    name: LPCSTR,
    paths: LPCSTR,
    out: LPSTR,
    callback: LPCVOID,
    context: LPVOID,
) -> HANDLE {
    finish(find_open(Search::Image, Locations::Paths(paths), name, out, callback, context), null_mut())
}

pub unsafe extern "win64" fn FindExecutableImageExW(
    name: LPCWSTR,
    paths: LPCWSTR,
    out: LPWSTR,
    callback: LPCVOID,
    context: LPVOID,
) -> HANDLE {
    finish(find_open(Search::Image, Locations::Paths(paths), name, out, callback, context), null_mut())
}

pub unsafe extern "win64" fn SymFindExecutableImage(
    process: HANDLE,
    name: LPCSTR,
    out: LPSTR,
    callback: LPCVOID,
    context: LPVOID,
) -> HANDLE {
    finish(find_open(Search::Image, Locations::Session(process), name, out, callback, context), null_mut())
}

pub unsafe extern "win64" fn SymFindExecutableImageW(
    process: HANDLE,
    name: LPCWSTR,
    out: LPWSTR,
    callback: LPCVOID,
    context: LPVOID,
) -> HANDLE {
    finish(find_open(Search::Image, Locations::Session(process), name, out, callback, context), null_mut())
}

pub unsafe extern "win64" fn FindDebugInfoFile(name: LPCSTR, paths: LPCSTR, out: LPSTR) -> HANDLE {
    finish(find_open(Search::Debug, Locations::Paths(paths), name, out, null(), null_mut()), null_mut())
}

pub unsafe extern "win64" fn FindDebugInfoFileEx(
    name: LPCSTR,
    paths: LPCSTR,
    out: LPSTR,
    callback: LPCVOID,
    context: LPVOID,
) -> HANDLE {
    finish(find_open(Search::DebugEx, Locations::Paths(paths), name, out, callback, context), null_mut())
}

pub unsafe extern "win64" fn FindDebugInfoFileExW(
    name: LPCWSTR,
    paths: LPCWSTR,
    out: LPWSTR,
    callback: LPCVOID,
    context: LPVOID,
) -> HANDLE {
    finish(find_open(Search::DebugEx, Locations::Paths(paths), name, out, callback, context), null_mut())
}

pub unsafe extern "win64" fn SymFindDebugInfoFile(
    process: HANDLE,
    name: LPCSTR,
    out: LPSTR,
    callback: LPCVOID,
    context: LPVOID,
) -> HANDLE {
    finish(find_open(Search::DebugEx, Locations::Session(process), name, out, callback, context), null_mut())
}

pub unsafe extern "win64" fn SymFindDebugInfoFileW(
    process: HANDLE,
    name: LPCWSTR,
    out: LPWSTR,
    callback: LPCVOID,
    context: LPVOID,
) -> HANDLE {
    finish(find_open(Search::DebugEx, Locations::Session(process), name, out, callback, context), null_mut())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::super::{
        tests::build_minimal_pdb_with_id, SymCleanup, SymGetOptions, SymInitialize, SymRegisterCallbackW64,
        SymSetOptions, SymSetSearchPath,
    };
    use super::*;
    use std::fs;
    use std::ptr::addr_of_mut;

    pub const ROOT: &str = r"M:\DbgPaths";
    const SEARCH: &str = r"M:\DbgPaths\A;M:\DbgPaths\B";

    pub struct Fixture {
        base: PathBuf,
        _mount: path::tests::ScopedMountGuard,
    }

    impl Fixture {
        pub fn new() -> Self {
            let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap();
            let base = std::env::temp_dir().join(format!(
                "pf_dbg_paths_{}_{}",
                std::process::id(),
                stamp.as_nanos()
            ));
            fs::create_dir(&base).unwrap();
            let _mount = path::tests::scoped_mount_for_test(ROOT, &base);
            Self { base, _mount }
        }

        pub fn file(&self, name: &str, bytes: &[u8]) {
            let full = self.base.join(name);
            fs::create_dir_all(full.parent().unwrap()).unwrap();
            fs::write(full, bytes).unwrap();
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.base);
        }
    }

    pub struct Session(Box<u8>, u32);
    impl Session {
        pub unsafe fn new(search: &str) -> Self {
            let session = Self(Box::new(0), SymGetOptions());
            assert_eq!(SymInitialize(session.handle(), u8::encode(search).as_ptr(), FALSE), TRUE);
            SymSetOptions(0);
            session
        }

        pub fn handle(&self) -> HANDLE {
            std::ptr::from_ref(&*self.0).cast_mut().cast()
        }
    }

    impl Drop for Session {
        fn drop(&mut self) {
            unsafe {
                SymCleanup(self.handle());
                SymSetOptions(self.1);
            }
        }
    }

    #[test]
    fn inaccessible_inputs_and_outputs_do_not_escape_or_leak_handles() {
        let fixture = Fixture::new();
        fixture.file("probe.dll", b"123");
        let root = u8::encode(ROOT);
        let leaf = c"probe.dll".as_ptr().cast();
        let n = crate::handles::live_count();
        unsafe {
            assert_eq!(u8::read(std::ptr::dangling(), 12), Err(err::ERROR_INVALID_PARAMETER));
            assert_eq!(u16::read(usize::MAX as LPCWSTR, 2), Err(err::ERROR_INVALID_PARAMETER));
            let out = std::ptr::dangling_mut();
            assert_eq!(SearchTreeForFile(root.as_ptr(), leaf, out), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert!(FindExecutableImage(leaf, root.as_ptr(), out).is_null());
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
        }
        assert_eq!(crate::handles::live_count(), n);
    }

    #[test]
    fn makes_parents_only_and_rejects_links_and_files_as_directories() {
        let f = Fixture::new();
        unsafe {
            let name = c"M:\\DbgPaths\\dir\\sub\\file.txt".as_ptr().cast();
            assert_eq!(MakeSureDirectoryPathExists(name), TRUE);
            teb::set_last_error(err::ERROR_ALREADY_EXISTS);
            assert_eq!(MakeSureDirectoryPathExists(name), TRUE);
            assert_eq!(teb::last_error(), 0);
            assert!(f.base.join("dir/sub").is_dir());
            assert!(!f.base.join("dir/sub/file.txt").exists());
            f.file("dir/sub/file.txt", b"data");
            assert_eq!(
                MakeSureDirectoryPathExists(c"M:\\DbgPaths\\dir\\sub\\file.txt\\".as_ptr().cast()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_ALREADY_EXISTS);
            assert_eq!(MakeSureDirectoryPathExists(null()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            std::os::unix::fs::symlink("dir", f.base.join("redirect")).unwrap();
            assert_eq!(
                MakeSureDirectoryPathExists(c"M:\\DbgPaths\\redirect\\child\\".as_ptr().cast()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);
            assert!(!f.base.join("dir/child").exists());
            assert!(local_file(r"M:\DbgPaths\redirect\sub\file.txt").is_err());
            for invalid in [
                r"\\server\share\x",
                r"\\.\pipe\q",
                "srv*cache",
                r"M:\NUL",
                "https://server/x",
                r"M:\AUX.pdb",
                r"M:\Lpt9.dir\x",
                r"M:\COM².txt",
                r"M:\CONIN$.bin",
                r"M:\aux .pdb",
                r"M:\normal.\file",
                r"M:\name ",
            ] {
                assert!(absolute_local(invalid).is_err(), "{invalid}");
            }
            assert!(absolute_local(r"M:\COM10\LPT10.txt").is_ok());
            let oversized = [b'x'; PATH_CAP];
            assert_eq!(MakeSureDirectoryPathExists(oversized.as_ptr()), FALSE);
            assert_eq!(teb::last_error(), ERROR_FILENAME_EXCED_RANGE);
        }
    }

    unsafe extern "win64" fn second(_name: LPCSTR, ctx: LPVOID) -> BOOL {
        let n = ctx.cast::<u32>().read_unaligned() + 1;
        ctx.cast::<u32>().write_unaligned(n);
        (n == 2) as BOOL
    }

    #[test]
    fn tree_suffixes_odd_wide_input_and_output_and_callback_termination() {
        let f = Fixture::new();
        f.file("A/symbol.dbg", b"a");
        f.file("B/symbol.dbg", b"b");
        std::os::unix::fs::symlink(".", f.base.join("0loop")).unwrap();
        unsafe {
            let mut raw = [0xcdu8; PATH_CAP * 2 + 2];
            let odd = raw.as_mut_ptr().add(1).cast::<u16>();
            strings::write_wide_z(odd, PATH_CAP, ROOT);
            let mask = strings::to_wide_z("B/SYMBOL.DBG");
            assert_eq!(SearchTreeForFileW(odd, mask.as_ptr(), odd), TRUE);
            let expected = r"M:\DbgPaths\B\symbol.dbg";
            assert_eq!(strings::from_wide(odd), expected);
            assert_eq!((raw[0], raw[1 + 2 * (expected.len() + 1)]), (0xcd, 0xcd));
            let previous = raw;
            let missing = strings::to_wide_z("no-such-file");
            assert_eq!(SearchTreeForFileW(strings::to_wide_z(ROOT).as_ptr(), missing.as_ptr(), odd), FALSE);
            assert_eq!(raw, previous);
            let root = u8::encode(ROOT);
            let file = b"SYMBOL.dbg\0";
            let mut count = [0u8; 6];
            let ctx = count.as_mut_ptr().add(1).cast();
            let cb = second as LPCVOID;
            crate::register_native_va(cb as u64, cb as usize);
            assert_eq!(EnumDirTree(null_mut(), root.as_ptr(), file.as_ptr(), null_mut(), cb, ctx), TRUE);
            assert_eq!(count, [0, 2, 0, 0, 0, 0]);
            assert_eq!(SearchTreeForFile(root.as_ptr(), file.as_ptr(), null_mut()), FALSE);
            let mut out = [0xccu8; PATH_CAP];
            // Start at two, so every subsequent callback declines its match.
            assert_eq!(
                EnumDirTree(null_mut(), root.as_ptr(), file.as_ptr(), out.as_mut_ptr(), cb, ctx),
                FALSE
            );
            assert_eq!(count[1], 4);
            assert_eq!(strings::from_ansi(out.as_ptr()), expected);
        }
    }

    #[test]
    fn enum_cancellation_via_initialized_session_releases_directory_handle() {
        unsafe extern "win64" fn cancel(_: HANDLE, action: u32, data: u64, ctx: u64) -> BOOL {
            if action == 7 && data != 0 {
                let dir = strings::from_wide((data + 24) as LPCWSTR);
                let count = ctx as *mut u32;
                count.write_unaligned(count.read_unaligned() + 1);
                return (dir == r"M:\DbgPaths\A") as BOOL;
            }
            FALSE
        }
        let f = Fixture::new();
        f.file("A/test.dbg", b"data");
        unsafe {
            let session = Session::new(ROOT);
            let process = session.handle();
            let mut calls = 0u32;
            crate::register_native_va(cancel as *const () as u64, cancel as *const () as usize);
            assert_eq!(SymRegisterCallbackW64(process, cancel as LPCVOID, addr_of_mut!(calls) as u64), TRUE);
            let before = crate::handles::live_count();
            assert_eq!(
                EnumDirTreeW(
                    process,
                    u16::encode(ROOT).as_ptr(),
                    u16::encode("test.dbg").as_ptr(),
                    null_mut(),
                    null(),
                    null_mut()
                ),
                FALSE
            );
            assert_eq!(teb::last_error(), ERROR_CANCELLED);
            assert_eq!(calls, 2);
            assert_eq!(crate::handles::live_count(), before);
        }
    }

    #[test]
    fn symbol_search_uses_only_leaf_and_keeps_a_snapshot_across_reentrant_callbacks() {
        unsafe extern "win64" fn skip_first(name: LPCSTR, context: LPVOID) -> BOOL {
            let process = context.cast::<HANDLE>().read_unaligned();
            SymSetSearchPath(process, c"unavailable".as_ptr().cast());
            strings::from_ansi(name).contains(r"\A\") as BOOL
        }
        let f = Fixture::new();
        f.file("A/sample.dbg", b"a");
        f.file("B/sample.dbg", b"b");
        unsafe {
            let session = Session::new(SEARCH);
            let mut process = session.handle();
            let mut out = [0xccu8; PATH_CAP];
            let input = c"X:\\elsewhere\\sample.dbg".as_ptr().cast();
            let cb = skip_first as LPCVOID;
            crate::register_native_va(cb as u64, cb as usize);
            assert_eq!(
                SymFindFileInPath(
                    process,
                    null(),
                    input,
                    null_mut(),
                    0,
                    0,
                    0,
                    out.as_mut_ptr(),
                    cb,
                    addr_of_mut!(process).cast()
                ),
                TRUE
            );
            assert_eq!(strings::from_ansi(out.as_ptr()), r"M:\DbgPaths\B\sample.dbg");
            assert_eq!(session_path(process).unwrap(), "unavailable");
            let previous = out;
            assert_eq!(
                FindFileInPath(
                    process,
                    u8::encode(ROOT).as_ptr(),
                    input,
                    null_mut(),
                    0,
                    0,
                    0,
                    out.as_mut_ptr()
                ),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_FILE_NOT_FOUND);
            assert_eq!(
                FindFileInSearchPath(
                    null_mut(),
                    u8::encode(SEARCH).as_ptr(),
                    input,
                    0,
                    0,
                    0,
                    out.as_mut_ptr()
                ),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(out, previous);
        }
    }

    #[test]
    fn exact_mode_distinguishes_guid_age_and_image_timestamp_size() {
        let f = Fixture::new();
        let guid = [0xab; 16];
        for (dir, age) in [("A", 7), ("B", 8)] {
            f.file(&format!("{dir}/sample.pdb"), &build_minimal_pdb_with_id("file.cpp", 2, 3, guid, age));
        }
        let mut dbg = [0u8; 48];
        dbg[..2].copy_from_slice(b"DI");
        dbg[8..12].copy_from_slice(&0x8222_3333u32.to_le_bytes());
        dbg[20..24].copy_from_slice(&0x4000u32.to_le_bytes());
        f.file("A/other.dbg", &dbg);
        unsafe {
            let session = Session::new(SEARCH);
            let process = session.handle();
            SymSetOptions(SYMOPT_EXACT_SYMBOLS);
            let mut id = [0u8; 18];
            id[1..17].copy_from_slice(&guid);
            let unaligned = id.as_mut_ptr().add(1).cast();
            let mut out = [0xccccu16; PATH_CAP];
            let name = u16::encode("sample.pdb");
            assert_eq!(
                SymFindFileInPathW(
                    process,
                    null(),
                    name.as_ptr(),
                    unaligned,
                    8,
                    0,
                    SSRVOPT_GUIDPTR,
                    out.as_mut_ptr(),
                    null(),
                    null_mut()
                ),
                TRUE
            );
            assert_eq!(strings::from_wide(out.as_ptr()), r"M:\DbgPaths\B\sample.pdb");
            let previous = out;
            assert_eq!(
                SymFindFileInPathW(
                    process,
                    null(),
                    name.as_ptr(),
                    unaligned,
                    9,
                    0,
                    SSRVOPT_GUIDPTR,
                    out.as_mut_ptr(),
                    null(),
                    null_mut()
                ),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_FILE_NOT_FOUND);
            assert_eq!(out, previous);
            let mut ansi = [0u8; PATH_CAP];
            let other = c"other.dbg".as_ptr().cast();
            id[1..5].copy_from_slice(&dbg[8..12]);
            assert_eq!(
                FindFileInPath(
                    process,
                    null(),
                    other,
                    unaligned,
                    0x4000,
                    0,
                    SSRVOPT_DWORDPTR,
                    ansi.as_mut_ptr()
                ),
                TRUE
            );
            assert_eq!(strings::from_ansi(ansi.as_ptr()), r"M:\DbgPaths\A\other.dbg");
            assert_eq!(
                FindFileInSearchPath(process, null(), other, 0x8222_3333, 0x4000, 0, ansi.as_mut_ptr()),
                TRUE
            );
            assert_eq!(
                FindFileInSearchPath(process, null(), other, 0x8222_3333, 0x5000, 0, ansi.as_mut_ptr()),
                FALSE
            );
            assert_eq!(
                FindFileInPath(
                    process,
                    null(),
                    other,
                    null_mut(),
                    0x4000,
                    0,
                    SSRVOPT_DWORDPTR,
                    ansi.as_mut_ptr()
                ),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
        }
    }

    #[test]
    fn indexed_store_tier_selection_verifies_file_identity_and_preserves_search_order() {
        let f = Fixture::new();
        let guid = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16];
        let key = "0403020106050807090A0B0C0D0E0F107";
        let relative = format!("test.pdb/{key}/test.pdb");
        let first = format!("A/{relative}");
        let second = format!("B/te/{relative}");
        let wrong = build_minimal_pdb_with_id("wrong.c", 0x100, 5, guid, 8);
        let exact = build_minimal_pdb_with_id("right.c", 0x100, 8, guid, 7);
        f.file("A/pingme.txt", b"");
        f.file(&first, &wrong);
        f.file("B/index2.txt", b"");
        f.file(&format!("B/{relative}"), &exact); // ignored on a two-tier store
        f.file(&format!("B/te/test.pdb/{key}/file.ptr"), b"unsupported");
        f.file("C/test.pdb", &exact);
        let query = format!(r"{ROOT}\A;srv*{ROOT}\B;{ROOT}\C");
        unsafe {
            let session = Session::new(&query);
            let file = u16::encode(r"X:\builder\test.pdb");
            let out = |age: u32| {
                let mut result = [0u16; PATH_CAP];
                assert_eq!(
                    SymFindFileInPathW(
                        session.handle(),
                        null(),
                        file.as_ptr(),
                        guid.as_ptr().cast_mut().cast(),
                        age,
                        0,
                        SSRVOPT_GUIDPTR,
                        result.as_mut_ptr(),
                        null(),
                        null_mut()
                    ),
                    TRUE
                );
                u16::input(result.as_ptr()).unwrap()
            };
            // Directory C is an ordinary fallback. No server or file.ptr is
            // consulted, and wrong content under the right key is skipped.
            assert_eq!(out(7), join(ROOT, r"C\test.pdb"));
            f.file(&second, &exact);
            assert_eq!(out(7), join(ROOT, &second.replace('/', "\\")));
            f.file(&first, &exact);
            assert_eq!(out(7), join(ROOT, &first.replace('/', "\\")));
            // An ordinary directory still uses its original loose behavior.
            assert_eq!(out(9), join(ROOT, r"C\test.pdb"));
        }
    }

    #[test]
    fn invalid_search_callbacks_fail_before_opening_files_or_writing_results() {
        let f = Fixture::new();
        f.file("present.exe", b"test");
        let root = u8::encode(ROOT);
        let leaf = c"present.exe".as_ptr().cast();
        let bad = std::ptr::dangling::<u8>().cast();
        let mut out = [0xa5u8; PATH_CAP];
        let count = crate::handles::live_count();
        unsafe {
            let session = Session::new(ROOT);
            assert_eq!(
                EnumDirTree(null_mut(), root.as_ptr(), leaf, out.as_mut_ptr(), bad, null_mut()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(
                SymFindFileInPath(
                    session.handle(),
                    null(),
                    leaf,
                    null_mut(),
                    0,
                    0,
                    0,
                    out.as_mut_ptr(),
                    bad,
                    null_mut()
                ),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert!(FindExecutableImageEx(leaf, root.as_ptr(), out.as_mut_ptr(), bad, null_mut()).is_null());
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
        }
        assert_eq!(out, [0xa5u8; PATH_CAP]);
        assert_eq!(crate::handles::live_count(), count);
    }

    #[test]
    fn stale_descriptors_and_callback_closed_handles_are_never_returned() {
        unsafe extern "win64" fn close(h: HANDLE, _: LPCSTR, closed: LPVOID) -> BOOL {
            closed.cast::<BOOL>().write_unaligned(CloseHandle(h));
            TRUE
        }

        let f = Fixture::new();
        f.file("module.exe", b"old");
        let path = join(ROOT, "module.exe");
        let borrowed = fs::File::open(local_file(&path).unwrap()).unwrap();
        assert_eq!(local_metadata(&borrowed, &path).unwrap().len(), 3);
        fs::rename(f.base.join("module.exe"), f.base.join("old.exe")).unwrap();
        f.file("module.exe", b"new contents");
        assert_eq!(local_metadata(&borrowed, &path).unwrap_err(), err::ERROR_ACCESS_DENIED);
        let n = crate::handles::live_count();
        let mut closed = FALSE;
        let mut out = [0xabu8; PATH_CAP];
        unsafe {
            let cb = close as LPCVOID;
            crate::register_native_va(cb as u64, cb as usize);
            let h = FindExecutableImageEx(
                u8::encode(&path).as_ptr(),
                u8::encode(ROOT).as_ptr(),
                out.as_mut_ptr(),
                cb,
                addr_of_mut!(closed).cast(),
            );
            assert!(h.is_null());
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
        }
        assert_eq!(closed, TRUE);
        assert_eq!(out, [0xab; PATH_CAP]);
        assert_eq!(crate::handles::live_count(), n);
    }

    #[test]
    fn empty_image_search_uses_the_guest_default_path_in_order() {
        struct Restore(Option<String>);
        impl Drop for Restore {
            fn drop(&mut self) {
                crate::process::set_env("PATH", self.0.as_deref());
            }
        }
        let _restore = Restore(crate::process::get_env("PATH"));
        let f = Fixture::new();
        f.file("A/guest-dbghelp-default.exe", b"A");
        f.file("B/guest-dbghelp-default.exe", b"BB");
        f.file("B/guest-dbghelp-default.dbg", b"DBG");
        let exe = u8::encode("guest-dbghelp-default.exe");
        let dbg = u8::encode("guest-dbghelp-default.dbg");
        crate::process::set_env("PATH", Some(SEARCH));
        unsafe {
            for paths in [null(), c"".as_ptr().cast()] {
                let mut out = [0u8; PATH_CAP];
                let image = FindExecutableImage(exe.as_ptr(), paths, out.as_mut_ptr());
                assert!(!image.is_null());
                assert_eq!(file::GetFileSize(image, null_mut()), 1);
                assert_eq!(CloseHandle(image), TRUE);
                assert_eq!(u8::input(out.as_ptr()).unwrap(), join(ROOT, r"A\guest-dbghelp-default.exe"));
                let h = FindDebugInfoFile(dbg.as_ptr(), paths, out.as_mut_ptr());
                assert!(!h.is_null());
                assert_eq!(file::GetFileSize(h, null_mut()), 3);
                assert_eq!(CloseHandle(h), TRUE);
                assert_eq!(u8::input(out.as_ptr()).unwrap(), join(ROOT, r"B\guest-dbghelp-default.dbg"));
            }
        }
    }

    #[test]
    fn debug_layout_callbacks_and_image_handles_are_real_and_caller_owned() {
        unsafe extern "win64" fn inspect(h: HANDLE, _name: LPCWSTR, ctx: LPVOID) -> BOOL {
            if file::GetFileSize(h, null_mut()) == 2 {
                ctx.cast::<HANDLE>().write_unaligned(h);
                return FALSE;
            }
            TRUE
        }
        let f = Fixture::new();
        f.file("A/Symbols/dll/module.dbg", b"no");
        f.file("A/dll/module.dbg", b"yes");
        f.file("B/module.exe", b"test");
        unsafe {
            let session = Session::new(SEARCH);
            let process = session.handle();
            let mut rejected: HANDLE = null_mut();
            let mut out = [0u16; PATH_CAP];
            let cb = inspect as LPCVOID;
            crate::register_native_va(cb as u64, cb as usize);
            let h = SymFindDebugInfoFileW(
                process,
                u16::encode("module.dll").as_ptr(),
                out.as_mut_ptr(),
                cb,
                addr_of_mut!(rejected).cast(),
            );
            assert!(!h.is_null() && !rejected.is_null());
            assert!(file::get_file(rejected).is_none());
            assert_eq!(strings::from_wide(out.as_ptr()), r"M:\DbgPaths\A\dll\module.dbg");
            assert_eq!(file::GetFileSize(h, null_mut()), 3);
            assert_eq!(CloseHandle(h), TRUE);
            let mut ansi = [0xccu8; PATH_CAP];
            let exe = c"module.exe".as_ptr().cast();
            let h = SymFindExecutableImage(process, exe, ansi.as_mut_ptr(), null(), null_mut());
            assert!(!h.is_null());
            assert_eq!(strings::from_ansi(ansi.as_ptr()), r"M:\DbgPaths\B\module.exe");
            assert_eq!(file::GetFileSize(h, null_mut()), 4);
            assert_eq!(CloseHandle(h), TRUE);
            let previous = ansi;
            assert!(FindExecutableImage(exe, u8::encode(ROOT).as_ptr(), ansi.as_mut_ptr()).is_null());
            assert_eq!(teb::last_error(), err::ERROR_FILE_NOT_FOUND);
            assert_eq!(ansi, previous);
            assert!(FindDebugInfoFile(null(), null(), ansi.as_mut_ptr()).is_null());
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
        }
    }

    #[test]
    fn legacy_and_current_file_search_have_distinct_call_shapes() {
        type Tree<T> = unsafe extern "win64" fn(*const T, *const T, *mut T) -> BOOL;
        type Enum<T> = unsafe extern "win64" fn(HANDLE, *const T, *const T, *mut T, LPCVOID, LPVOID) -> BOOL;
        type Open = unsafe extern "win64" fn(LPCSTR, LPCSTR, LPSTR) -> HANDLE;
        type OpenEx<T> = unsafe extern "win64" fn(*const T, *const T, *mut T, LPCVOID, LPVOID) -> HANDLE;
        type OpenSession<T> = unsafe extern "win64" fn(HANDLE, *const T, *mut T, LPCVOID, LPVOID) -> HANDLE;
        let make: unsafe extern "win64" fn(LPCSTR) -> BOOL = MakeSureDirectoryPathExists;
        let tree: Tree<u8> = SearchTreeForFile;
        let tree_w: Tree<u16> = SearchTreeForFileW;
        let enum_a: Enum<u8> = EnumDirTree;
        let enum_w: Enum<u16> = EnumDirTreeW;
        let debug: Open = FindDebugInfoFile;
        let image: Open = FindExecutableImage;
        let debug_ex: OpenEx<u8> = FindDebugInfoFileEx;
        let debug_ex_w: OpenEx<u16> = FindDebugInfoFileExW;
        let image_ex: OpenEx<u8> = FindExecutableImageEx;
        let image_ex_w: OpenEx<u16> = FindExecutableImageExW;
        let sym_debug: OpenSession<u8> = SymFindDebugInfoFile;
        let sym_debug_w: OpenSession<u16> = SymFindDebugInfoFileW;
        let sym_image: OpenSession<u8> = SymFindExecutableImage;
        let sym_image_w: OpenSession<u16> = SymFindExecutableImageW;
        let seven: unsafe extern "win64" fn(HANDLE, LPCSTR, LPCSTR, u32, u32, u32, LPSTR) -> BOOL =
            FindFileInSearchPath;
        let eight: unsafe extern "win64" fn(HANDLE, LPCSTR, LPCSTR, LPVOID, u32, u32, u32, LPSTR) -> BOOL =
            FindFileInPath;
        let ten: unsafe extern "win64" fn(
            HANDLE,
            LPCSTR,
            LPCSTR,
            LPVOID,
            u32,
            u32,
            u32,
            LPSTR,
            LPCVOID,
            LPVOID,
        ) -> BOOL = SymFindFileInPath;
        let ten_w: unsafe extern "win64" fn(
            HANDLE,
            LPCWSTR,
            LPCWSTR,
            LPVOID,
            u32,
            u32,
            u32,
            LPWSTR,
            LPCVOID,
            LPVOID,
        ) -> BOOL = SymFindFileInPathW;
        for (name, target) in [
            ("MakeSureDirectoryPathExists", make as *const ()),
            ("SearchTreeForFile", tree as *const ()),
            ("FindDebugInfoFile", debug as *const ()),
            ("FindDebugInfoFileEx", debug_ex as *const ()),
            ("FindExecutableImage", image as *const ()),
            ("FindExecutableImageEx", image_ex as *const ()),
            ("FindFileInSearchPath", seven as *const ()),
            ("FindFileInPath", eight as *const ()),
            ("SymFindFileInPath", ten as *const ()),
        ] {
            assert_eq!(crate::lookup("dbghelp.dll", name), Some(target), "{name}");
            assert_eq!(crate::lookup("imagehlp.dll", name), Some(target), "{name}");
        }
        for (name, target) in [
            ("SearchTreeForFileW", tree_w as *const ()),
            ("EnumDirTree", enum_a as *const ()),
            ("EnumDirTreeW", enum_w as *const ()),
            ("FindDebugInfoFileExW", debug_ex_w as *const ()),
            ("FindExecutableImageExW", image_ex_w as *const ()),
            ("SymFindDebugInfoFile", sym_debug as *const ()),
            ("SymFindDebugInfoFileW", sym_debug_w as *const ()),
            ("SymFindExecutableImage", sym_image as *const ()),
            ("SymFindExecutableImageW", sym_image_w as *const ()),
            ("SymFindFileInPathW", ten_w as *const ()),
        ] {
            assert_eq!(crate::lookup("dbghelp.dll", name), Some(target), "{name}");
        }
    }
}
