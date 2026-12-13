//! Guest DbgHelp directories and local symbol-file lookup. ABI and search
//! order adapted from Wine 12.0-rc2 include/dbghelp.h and
//! dlls/dbghelp/{path.c,symbol.c}. Copyright 1993 Eric Youngdale and
//! 2003, 2004, 2008 Eric Pouech. LGPL-2.1-or-later.
//!
//! Wine leaves the entry points stubbed. Microsoft DbgHelp.h specifies
//! size_t buffer capacities and a full HANDLE for the home-directory setter.
//! No directory is created, no file is copied and no server is contacted.

use super::file_index::{read_index, FileIndex};
use super::paths_local::{
    absolute_local, join, local_directory, session_path, store_file, store_root, symbol_candidates,
    write_path, Identity, Unit,
};
use crate::kernel32::{memory::inaccessible, sysinfo::SYSTEM_DIR};
use crate::types::*;
use crate::{path, process, teb};
use std::cell::RefCell;
use std::ffi::CString;
use std::os::unix::ffi::OsStrExt;
use std::ptr::null_mut;
use std::thread::LocalKey;

const HOME: &str = "DBGHELP_HOMEDIR";
const MAX_PATH: usize = 260;
const MAX_SEARCH_PATH: usize = 32768;
const SF_IMAGE: u32 = 0;
const SF_DBG: u32 = 1;
const SF_PDB: u32 = 2;
type Result<T> = std::result::Result<T, u32>;

fn finish<T>(result: Result<T>, failure: T) -> T {
    result.unwrap_or_else(|error| {
        teb::set_last_error(error);
        failure
    })
}

fn check_output<T: Unit>(dst: *mut T, capacity: usize, data: &[T]) -> Result<usize> {
    if dst.is_null() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    if data.len() > capacity {
        return Err(err::ERROR_INSUFFICIENT_BUFFER);
    }
    let n = std::mem::size_of_val(data);
    if inaccessible(dst as usize, n, true).is_some() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    Ok(n)
}

// Store only a guest environment variable, shared across DbgHelp sessions.
// Keep a stable per-thread return value for reset or fallback calls that
// have no usable caller-provided string.
thread_local! {
    static FALLBACK_A: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    static FALLBACK_W: RefCell<Vec<u16>> = const { RefCell::new(Vec::new()) };
}

fn writable(name: &str) -> Result<bool> {
    let host = match local_directory(name) {
        Ok(dir) => dir,
        Err(err::ERROR_PATH_NOT_FOUND) => return Ok(false),
        Err(error) => return Err(error),
    };
    if path::is_protected_host_write(&host) {
        return Ok(false);
    }
    let name = CString::new(host.as_os_str().as_bytes()).map_err(|_| err::ERROR_INVALID_NAME)?;
    Ok(unsafe { libc::access(name.as_ptr(), libc::W_OK | libc::X_OK) } == 0)
}

unsafe fn set_home<T: Unit + 'static>(
    process: HANDLE,
    dir: *const T,
    fallback: &'static LocalKey<RefCell<Vec<T>>>,
) -> Result<*mut T> {
    session_path(process)?;
    let requested = if dir.is_null() { SYSTEM_DIR.to_owned() } else { T::input(dir)? };
    let name = absolute_local(&requested)?;
    let accepted = writable(&name)?;
    let home = if accepted {
        name
    } else {
        let common = process::get_env("ProgramData")
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| r"C:\ProgramData".into());
        let common = absolute_local(&common)?;
        if !writable(&common)? {
            return Err(err::ERROR_ACCESS_DENIED);
        }
        common
    };
    process::set_env(HOME, Some(&home));
    if accepted && !dir.is_null() {
        return Ok(dir.cast_mut());
    }
    Ok(fallback.with(|slot| {
        let mut text = slot.borrow_mut();
        *text = T::encode(&home);
        text.as_mut_ptr()
    }))
}

unsafe fn get_home<T: Unit>(kind: u32, dir: *mut T, capacity: usize) -> Result<*mut T> {
    let home = process::get_env(HOME).filter(|s| !s.is_empty()).unwrap_or_else(|| SYSTEM_DIR.to_owned());
    let home = absolute_local(&home)?;
    let path = match kind {
        0 => home,
        1 => join(&home, "sym"),
        2 => join(&home, "src"),
        _ => return Err(err::ERROR_INVALID_PARAMETER),
    };
    let data = T::encode(&path);
    check_output(dir, capacity, &data)?;
    write_path(dir, &data);
    Ok(dir)
}

pub unsafe extern "win64" fn SymGetHomeDirectory(kind: u32, dir: LPSTR, capacity: usize) -> LPSTR {
    finish(get_home(kind, dir, capacity), null_mut())
}

pub unsafe extern "win64" fn SymGetHomeDirectoryW(kind: u32, dir: LPWSTR, capacity: usize) -> LPWSTR {
    finish(get_home(kind, dir, capacity), null_mut())
}

pub unsafe extern "win64" fn SymSetHomeDirectory(process: HANDLE, dir: LPCSTR) -> LPSTR {
    finish(set_home(process, dir, &FALLBACK_A), null_mut())
}

pub unsafe extern "win64" fn SymSetHomeDirectoryW(process: HANDLE, dir: LPCWSTR) -> LPWSTR {
    finish(set_home(process, dir, &FALLBACK_W), null_mut())
}

// DbgHelp assumes HTTP(S) stores exist. Check the spelling only. Even an
// explicit SRV chain must never start a connection or populate a cache.
fn web_store(url: &str) -> Result<()> {
    let (scheme, rest) = url.split_once("://").ok_or(err::ERROR_INVALID_NAME)?;
    if !(scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https")) {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.is_empty() || rest.contains(['\\', '*']) || rest.chars().any(char::is_whitespace) {
        return Err(err::ERROR_INVALID_NAME);
    }
    let port = if let Some(literal) = authority.strip_prefix('[') {
        let (address, suffix) = literal.split_once(']').ok_or(err::ERROR_INVALID_NAME)?;
        address.parse::<std::net::Ipv6Addr>().map_err(|_| err::ERROR_INVALID_NAME)?;
        suffix
    } else {
        let (host, suffix) = authority.split_at(authority.find(':').unwrap_or(authority.len()));
        if host.strip_suffix('.').unwrap_or(host).split('.').any(|part| {
            part.is_empty() || !part.chars().all(|c| c.is_alphanumeric() || matches!(c, '-' | '_'))
        }) {
            return Err(err::ERROR_INVALID_NAME);
        }
        suffix
    };
    if !port.is_empty() {
        port.strip_prefix(':').and_then(|s| s.parse::<u16>().ok()).ok_or(err::ERROR_INVALID_NAME)?;
    }
    Ok(())
}

fn store_path(path: &str) -> Result<()> {
    if path.is_empty() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    if path.contains(';') || path.chars().any(char::is_control) {
        return Err(err::ERROR_INVALID_NAME);
    }
    let mut store = path;
    let tagged = path.get(..4).is_some_and(|s| s.eq_ignore_ascii_case("srv*"));
    if tagged {
        store = &path[4..];
        if store.is_empty() {
            return Ok(()); // The default symbol store.
        }
        // Microsoft "Using SymSrv" documents at most ten elements. A blank
        // downstream element denotes the default cache. Only the last element
        // can be a URL. Validate cache names without opening or creating them.
        let mut elements = 1;
        while let Some((cache, next)) = store.split_once('*') {
            if elements >= 10 || cache.contains("://") {
                return Err(err::ERROR_INVALID_NAME);
            }
            if !cache.is_empty() {
                absolute_local(cache)?;
            }
            elements += 1;
            store = next;
        }
        if store.is_empty() {
            return Err(err::ERROR_INVALID_NAME);
        }
    }
    if store.contains("://") {
        return web_store(store);
    }
    // An explicit SRV element designates a store. Ordinary directories
    // need the marker used for automatic symbol-store recognition.
    if tagged {
        local_directory(store)?;
    } else {
        store_file(store, "pingme.txt")?;
    }
    Ok(())
}

unsafe fn is_store<T: Unit>(process: HANDLE, path: *const T) -> Result<BOOL> {
    if !process.is_null() {
        session_path(process)?;
    }
    store_path(&T::read(path, MAX_SEARCH_PATH)?)?;
    Ok(TRUE)
}

pub unsafe extern "win64" fn SymSrvIsStore(process: HANDLE, path: LPCSTR) -> BOOL {
    finish(is_store(process, path), FALSE)
}

pub unsafe extern "win64" fn SymSrvIsStoreW(process: HANDLE, path: LPCWSTR) -> BOOL {
    finish(is_store(process, path), FALSE)
}

fn local_search(process: HANDLE, supplied: String) -> Result<String> {
    // A nonempty explicit SymPath permits a zero process without SymInitialize.
    let current = if process.is_null() {
        if supplied.is_empty() {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        String::new()
    } else {
        session_path(process)?
    };
    let search = if supplied.is_empty() { current } else { supplied };
    let mut directories = Vec::new();
    let mut failure = err::ERROR_NOT_SUPPORTED;
    for element in search.split(';').filter(|s| !s.is_empty()) {
        if element.contains('*') || element.contains("://") {
            if let Ok(root) = store_root(element) {
                directories.push(format!("srv*{root}"));
            }
            continue;
        }
        let Ok(full) = absolute_local(element) else { continue };
        match local_directory(&full) {
            Ok(_) => directories.push(full),
            Err(error) => failure = error,
        }
    }
    if directories.is_empty() && !search.is_empty() {
        if failure == err::ERROR_NOT_SUPPORTED {
            log::warn!("dbghelp!SymGetSymbolFile requires a local directory or uncompressed symbol store");
        }
        return Err(failure);
    }
    Ok(directories.join(";"))
}

fn leaf(name: &str) -> Result<&str> {
    let base = name.rsplit(['\\', '/']).next().unwrap_or_default();
    if matches!(base, "" | "." | "..") || base.contains([':', '*', '?', '%']) {
        return Err(err::ERROR_INVALID_NAME);
    }
    Ok(base)
}

fn input_index(image: &str, search: &str) -> Result<(String, FileIndex)> {
    let full = absolute_local(image)?;
    let name = leaf(&full)?;
    match read_index(&full) {
        Ok(index) => return Ok((full, index)),
        Err(err::ERROR_FILE_NOT_FOUND | err::ERROR_PATH_NOT_FOUND) => {}
        Err(error) => return Err(error),
    }
    for candidate in symbol_candidates(&full, search, name, None, false) {
        if let Ok(index) = read_index(&candidate) {
            return Ok((candidate, index));
        }
    }
    Err(err::ERROR_FILE_NOT_FOUND)
}

fn debug_file(image: &str, search: &str, input: &FileIndex) -> Result<(String, FileIndex)> {
    matching_debug_file(image, search, input, true, |_| Ok(()))
}

// Module loading additionally requires a usable AMD64 CodeView record.
// Keep trying later candidates if one with this timestamp and size fails
// those stricter checks.
pub(super) fn matching_debug_file(
    image: &str,
    search: &str,
    input: &FileIndex,
    adjacent: bool,
    validate: impl Fn(&FileIndex) -> Result<()>,
) -> Result<(String, FileIndex)> {
    // IMAGE_DEBUG_MISC can contain the full path used on a build machine.
    // Only its final component is useful beneath the guest's configured roots.
    let source =
        if input.stripped && !input.dbgfile.is_empty() { leaf(&input.dbgfile)? } else { leaf(image)? };
    let stem = source.rsplit_once('.').map_or(source, |(stem, _)| stem);
    let name = format!("{stem}.dbg");
    let identity = Identity::Signature(input.timestamp, input.size);
    let mut failure = err::ERROR_FILE_NOT_FOUND;
    for candidate in symbol_candidates(image, search, &name, Some(identity), adjacent) {
        let Ok(found) = read_index(&candidate) else { continue };
        if found.is_dbg && found.timestamp == input.timestamp && found.size == input.size {
            match validate(&found) {
                Ok(()) if !found.incomplete => return Ok((candidate, found)),
                Ok(()) => {}
                Err(error) => failure = error,
            }
        }
    }
    Err(failure)
}

fn resolve(image: &str, search: &str, kind: u32) -> Result<String> {
    if kind == 3 {
        log::warn!("dbghelp!SymGetSymbolFile does not support the reserved sfMpd type");
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    if !matches!(kind, SF_IMAGE | SF_DBG | SF_PDB) {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let (image, mut input) = input_index(image, search)?;
    if input.is_pdb {
        return (kind == SF_PDB).then_some(image).ok_or(err::ERROR_INVALID_PARAMETER);
    }
    if input.is_dbg && input.incomplete {
        return Err(err::ERROR_BAD_EXE_FORMAT);
    }
    if kind == SF_IMAGE {
        if input.is_dbg {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        let identity = Identity::Signature(input.timestamp, input.size);
        for candidate in symbol_candidates(&image, search, leaf(&image)?, Some(identity), false) {
            let Ok(found) = read_index(&candidate) else { continue };
            if !found.is_pdb
                && !found.is_dbg
                && found.timestamp == input.timestamp
                && found.size == input.size
            {
                return Ok(candidate);
            }
        }
        return Ok(image);
    }
    if kind == SF_DBG {
        return if input.is_dbg { Ok(image) } else { debug_file(&image, search, &input).map(|v| v.0) };
    }
    if input.stripped && input.pdbfile.is_empty() {
        input = debug_file(&image, search, &input)?.1;
    }
    if input.pdbfile.is_empty() {
        return Err(err::ERROR_FILE_NOT_FOUND);
    }
    let identity = Identity::pdb(input.guid, input.sig, input.age);
    for candidate in symbol_candidates(&image, search, leaf(&input.pdbfile)?, identity, true) {
        let Ok(found) = read_index(&candidate) else { continue };
        let same_id = if found.legacy_pdb {
            input.sig != 0 && found.sig == input.sig
        } else {
            input.guid != [0; 16] && found.guid == input.guid
        };
        if found.is_pdb && same_id && found.age == input.age {
            return Ok(candidate);
        }
    }
    Err(err::ERROR_FILE_NOT_FOUND)
}

unsafe fn symbol_file<T: Unit>(
    process: HANDLE,
    search: *const T,
    image: *const T,
    kind: u32,
    symbol: *mut T,
    symbol_capacity: usize,
    full: *mut T,
    full_capacity: usize,
) -> Result<BOOL> {
    if symbol.is_null() || full.is_null() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    if full_capacity < MAX_PATH || symbol_capacity == 0 {
        return Err(err::ERROR_INSUFFICIENT_BUFFER);
    }
    let search = local_search(process, T::read(search, MAX_SEARCH_PATH)?)?;
    let image = T::input(image)?;
    let resolved = resolve(&image, &search, kind)?;
    let name = T::encode(leaf(&resolved)?);
    let path = T::encode(&resolved);
    // Validate both complete buffers before writing either one.
    let a = check_output(symbol, symbol_capacity, &name)?;
    let b = check_output(full, full_capacity, &path)?;
    let a_end = (symbol as usize).checked_add(a).ok_or(err::ERROR_INVALID_PARAMETER)?;
    let b_end = (full as usize).checked_add(b).ok_or(err::ERROR_INVALID_PARAMETER)?;
    if (symbol as usize) < b_end && (full as usize) < a_end {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    write_path(symbol, &name);
    write_path(full, &path);
    Ok(TRUE)
}

pub unsafe extern "win64" fn SymGetSymbolFile(
    process: HANDLE,
    search: LPCSTR,
    image: LPCSTR,
    kind: u32,
    symbol: LPSTR,
    symbol_capacity: usize,
    full: LPSTR,
    full_capacity: usize,
) -> BOOL {
    finish(symbol_file(process, search, image, kind, symbol, symbol_capacity, full, full_capacity), FALSE)
}

pub unsafe extern "win64" fn SymGetSymbolFileW(
    process: HANDLE,
    search: LPCWSTR,
    image: LPCWSTR,
    kind: u32,
    symbol: LPWSTR,
    symbol_capacity: usize,
    full: LPWSTR,
    full_capacity: usize,
) -> BOOL {
    finish(symbol_file(process, search, image, kind, symbol, symbol_capacity, full, full_capacity), FALSE)
}

#[cfg(test)]
mod tests {
    use super::super::{
        module_file::tests::{mock_pe, separate_dbg, stripped_pe},
        paths_local::tests::{Fixture, Session, ROOT},
        tests::build_minimal_pdb_with_id,
    };
    use super::*;
    use std::ptr::null;

    struct GuestEnv(Option<String>, Option<String>);
    impl Drop for GuestEnv {
        fn drop(&mut self) {
            process::set_env(HOME, self.0.as_deref());
            process::set_env("ProgramData", self.1.as_deref());
        }
    }

    #[test]
    fn home_directory_roundtrips_in_the_guest_without_creating_any_stores() {
        let _restore = GuestEnv(process::get_env(HOME), process::get_env("ProgramData"));
        process::set_env(HOME, None);
        let f = Fixture::new();
        f.file("common/marker", b"");
        f.file("Δhome/marker", b"");
        let common = join(ROOT, "common");
        let home = join(ROOT, "Δhome");
        process::set_env("ProgramData", Some(&common));
        unsafe {
            let session = Session::new(ROOT);
            let h = session.handle();
            let mut ansi = [0xa5u8; MAX_PATH];
            let out = ansi.as_mut_ptr();
            assert_eq!(SymGetHomeDirectory(0, out, MAX_PATH), out);
            assert_eq!(u8::input(out).unwrap(), SYSTEM_DIR);

            let mut odd = vec![0xa5];
            odd.extend(u16::encode(&home).into_iter().flat_map(u16::to_le_bytes));
            let supplied = odd.as_mut_ptr().add(1).cast();
            assert_eq!(SymSetHomeDirectoryW(h, supplied), supplied);
            assert_eq!(process::get_env(HOME).as_deref(), Some(home.as_str()));
            for (kind, path) in [(0, home.clone()), (1, join(&home, "sym")), (2, join(&home, "src"))] {
                ansi.fill(0xa5);
                assert!(SymGetHomeDirectory(kind, out, path.len()).is_null());
                assert_eq!(teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
                assert_eq!(ansi, [0xa5; MAX_PATH]);
                assert_eq!(SymGetHomeDirectory(kind, out, path.len() + 1), out);
                assert_eq!(u8::input(out).unwrap(), path);
                assert_eq!(ansi[path.len() + 1], 0xa5);
            }
            let dir = local_directory(&home).unwrap();
            assert!(!dir.join("sym").exists() && !dir.join("src").exists());
            assert!(SymGetHomeDirectory(3, out, MAX_PATH).is_null());
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            let invalid = std::ptr::from_ref(&out).cast_mut().cast();
            assert!(SymSetHomeDirectory(invalid, null()).is_null());
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
            let remote = u8::encode(r"\\server\symbols");
            assert!(SymSetHomeDirectory(h, remote.as_ptr()).is_null());
            assert_eq!(process::get_env(HOME).as_deref(), Some(home.as_str()));
            let missing = u8::encode(&join(ROOT, "missing"));
            let fallback = SymSetHomeDirectory(h, missing.as_ptr());
            assert_eq!(u8::input(fallback).unwrap(), common);
            let mut wide = [0xa5u8; 2 * MAX_PATH + 2];
            let output = wide.as_mut_ptr().add(1).cast();
            assert_eq!(SymGetHomeDirectoryW(0, output, MAX_PATH), output);
            assert_eq!(u16::input(output).unwrap(), common);
            assert_eq!((wide[0], wide[2 * common.encode_utf16().count() + 3]), (0xa5, 0xa5));
            assert!(!local_directory(ROOT).unwrap().join("missing").exists());
        }
    }

    const GUID: [u8; 16] = [0x51; 16];
    const IMAGE: &str = r"M:\DbgPaths\bin\Mock.DLL";
    const STORE: &str = r"M:\DbgPaths\store";

    #[test]
    fn finds_validated_pe_and_pdb_with_explicit_or_registered_paths() {
        let f = Fixture::new();
        f.file("bin/Mock.DLL", &mock_pe());
        f.file("store/Mock.DLL", &mock_pe());
        f.file("store/mock.pdb", &build_minimal_pdb_with_id("wrong.cpp", 0x100, 20, GUID, 8));
        f.file("store/symbols/dll/mock.pdb", &build_minimal_pdb_with_id("right.cpp", 0x100, 30, GUID, 7));
        unsafe {
            let search = u8::encode(&format!(r"srv*disabled;{STORE}"));
            let image = u8::encode(IMAGE);
            let mut symbol = [0xa5; 32];
            let mut full = [0xa5; MAX_PATH + 1];
            let mut query = |kind| {
                SymGetSymbolFile(
                    null_mut(),
                    search.as_ptr(),
                    image.as_ptr(),
                    kind,
                    symbol.as_mut_ptr(),
                    symbol.len(),
                    full.as_mut_ptr(),
                    MAX_PATH,
                )
            };
            assert_eq!(query(SF_IMAGE), TRUE);
            assert_eq!(u8::input(symbol.as_ptr()).unwrap(), "Mock.DLL");
            assert_eq!(u8::input(full.as_ptr()).unwrap(), join(STORE, "Mock.DLL"));
            let moved = join(ROOT, r"original\location\Mock.DLL");
            assert_eq!(resolve(&moved, STORE, SF_IMAGE).unwrap(), join(STORE, "Mock.DLL"));
            let session = Session::new(STORE);
            let mut symbol = [0xa5u8; 68];
            let mut full = [0xa5u8; MAX_PATH * 2 + 2];
            let name = symbol.as_mut_ptr().add(1).cast();
            let path = full.as_mut_ptr().add(1).cast();
            assert_eq!(
                SymGetSymbolFileW(
                    session.handle(),
                    null(),
                    u16::encode(IMAGE).as_ptr(),
                    SF_PDB,
                    name,
                    9,
                    path,
                    MAX_PATH
                ),
                TRUE
            );
            assert_eq!(u16::input(name).unwrap(), "mock.pdb");
            assert!(u16::input(path).unwrap().eq_ignore_ascii_case(&join(STORE, r"symbols\dll\mock.pdb")));
            assert_eq!((symbol[0], symbol[19], full[0], full[MAX_PATH * 2 + 1]), (0xa5, 0xa5, 0xa5, 0xa5));
        }
    }

    fn put(b: &mut [u8], at: usize, value: u32) {
        b[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }

    #[test]
    fn explicit_local_store_uses_pe_and_codeview_keys() {
        let f = Fixture::new();
        f.file("bin/Mock.DLL", &mock_pe());
        let pe = "store/Mock.DLL/130456782000/Mock.DLL";
        let pdb = format!("store/mock.pdb/{}7/mock.pdb", "51".repeat(16));
        f.file(pe, &mock_pe());
        f.file(&pdb, &build_minimal_pdb_with_id("file.cpp", 0x108, 51, GUID, 7));
        unsafe {
            let search = u8::encode(&format!("srv*{STORE}"));
            let image = u8::encode(IMAGE);
            for (kind, wanted) in [(SF_IMAGE, pe), (SF_PDB, pdb.as_str())] {
                let mut symbol = [0xa5u8; 16];
                let mut full = [0xa5u8; MAX_PATH];
                assert_eq!(
                    SymGetSymbolFile(
                        null_mut(),
                        search.as_ptr(),
                        image.as_ptr(),
                        kind,
                        symbol.as_mut_ptr(),
                        symbol.len(),
                        full.as_mut_ptr(),
                        full.len(),
                    ),
                    TRUE
                );
                assert_eq!(u8::input(full.as_ptr()).unwrap(), join(ROOT, &wanted.replace('/', "\\")));
                assert_eq!(u8::input(symbol.as_ptr()).unwrap(), leaf(wanted).unwrap());
            }
        }
    }

    #[test]
    fn stripped_pe_uses_a_matching_separate_dbg_to_find_the_pdb() {
        let f = Fixture::new();
        f.file("bin/Mock.DLL", &stripped_pe(false));
        let mut dbg = separate_dbg();
        put(&mut dbg, 8, 0);
        f.file("store/renamed.dbg", &dbg);
        assert_eq!(resolve(IMAGE, STORE, SF_DBG), Err(err::ERROR_FILE_NOT_FOUND));
        put(&mut dbg, 8, 0x1304_5678);
        f.file("store/renamed.dbg", &dbg);
        f.file("store/mock.pdb", &build_minimal_pdb_with_id("right.cpp", 0x100, 30, GUID, 7));
        assert_eq!(resolve(IMAGE, STORE, SF_DBG), Ok(join(STORE, "renamed.dbg")));
        assert_eq!(resolve(IMAGE, STORE, SF_PDB), Ok(join(STORE, "mock.pdb")));
    }

    #[test]
    fn failures_preserve_both_outputs_and_do_not_contact_servers() {
        let f = Fixture::new();
        f.file("bin/Mock.DLL", &mock_pe());
        f.file("store/mock.pdb", &build_minimal_pdb_with_id("bad.cpp", 0x100, 42, [0x33; 16], 7));
        unsafe {
            let mut symbol = [0xa5u8; MAX_PATH];
            let mut full = [0xa5u8; MAX_PATH];
            let name = symbol.as_mut_ptr();
            let path = full.as_mut_ptr();
            let image = u8::encode(IMAGE);
            let search = u8::encode(STORE);
            let server = u8::encode("srv*disabled");
            let query = |dirs, kind, cap, target, len| {
                SymGetSymbolFile(null_mut(), dirs, image.as_ptr(), kind, name, cap, target, len)
            };
            for (dirs, kind, cap, target, len, error) in [
                (null(), SF_IMAGE, MAX_PATH, path, MAX_PATH, err::ERROR_INVALID_PARAMETER),
                (server.as_ptr(), SF_PDB, MAX_PATH, path, MAX_PATH, err::ERROR_NOT_SUPPORTED),
                (search.as_ptr(), SF_PDB, MAX_PATH, path, MAX_PATH, err::ERROR_FILE_NOT_FOUND),
                (search.as_ptr(), SF_IMAGE, 8, path, MAX_PATH, err::ERROR_INSUFFICIENT_BUFFER),
                (search.as_ptr(), SF_IMAGE, MAX_PATH, path, MAX_PATH - 1, err::ERROR_INSUFFICIENT_BUFFER),
                (search.as_ptr(), SF_IMAGE, MAX_PATH, name, MAX_PATH, err::ERROR_INVALID_PARAMETER),
                (search.as_ptr(), 3, MAX_PATH, path, MAX_PATH, err::ERROR_NOT_SUPPORTED),
            ] {
                assert_eq!(query(dirs, kind, cap, target, len), FALSE);
                assert_eq!(teb::last_error(), error);
                assert_eq!(symbol, [0xa5; MAX_PATH]);
                assert_eq!(full, [0xa5; MAX_PATH]);
            }
        }
    }

    #[test]
    fn store_detection_requires_a_local_root_marker_and_a_valid_session_if_supplied() {
        let f = Fixture::new();
        f.file("sub/pingme.txt", b"");
        f.file("dir/pingme.txt/child", b"");
        unsafe {
            let session = Session::new(ROOT);
            let h = session.handle();
            let sub = u8::encode(&join(ROOT, "sub"));
            assert_eq!(SymSrvIsStore(h, u8::encode(ROOT).as_ptr()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_FILE_NOT_FOUND);
            let tagged = u8::encode(&format!("SRV*{ROOT}"));
            assert_eq!(SymSrvIsStore(h, tagged.as_ptr()), TRUE);
            let missing = u8::encode(&format!(r"SRV*{ROOT}\missing"));
            assert_eq!(SymSrvIsStore(h, missing.as_ptr()), FALSE);
            assert_eq!(SymSrvIsStore(null_mut(), sub.as_ptr()), TRUE);
            assert_eq!(SymSrvIsStore(h, sub.as_ptr()), TRUE);
            assert_eq!(SymSrvIsStoreW(h, u16::encode(&join(ROOT, "dir")).as_ptr()), FALSE);
            let chain = format!(r"sRv*{ROOT}\cache*{ROOT}\sub");
            assert_eq!(SymSrvIsStoreW(h, u16::encode(&chain).as_ptr()), TRUE);
            assert!(local_directory(&join(ROOT, "cache")).is_err());
            assert_eq!(SymSrvIsStore(null_mut(), null()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            drop(session);
            assert_eq!(SymSrvIsStore(h, sub.as_ptr()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
        }
    }

    #[test]
    fn default_and_web_stores_are_recognized_by_syntax_only() {
        unsafe {
            for name in [
                "SRV*",
                "hTtP://symbols.invalid:8080",
                "https://[::1]:443/symbols",
                "srv**https://symbols.invalid/symbols",
                r"SRV*M:\cache*http://symbols.invalid",
            ] {
                assert_eq!(SymSrvIsStoreW(null_mut(), u16::encode(name).as_ptr()), TRUE, "{name}");
            }
            for name in [
                r"\\machine\symbols",
                "https:///symbols",
                "file://machine/dir",
                "http://:80/hello",
                "http://[::1]:70000/",
                "http://bad host/",
                "srv*http://symbols.invalid*next",
                "srv*one*two*three*four*five*six*seven*eight*nine*ten*https://symbols.invalid",
                "srv*;srv*",
            ] {
                assert_eq!(SymSrvIsStore(null_mut(), u8::encode(name).as_ptr()), FALSE, "{name}");
            }
        }
    }

    #[test]
    fn symbol_and_directory_signatures_keep_handles_and_capacities_pointer_sized() {
        let ga: unsafe extern "win64" fn(u32, LPSTR, usize) -> LPSTR = SymGetHomeDirectory;
        let gw: unsafe extern "win64" fn(u32, LPWSTR, usize) -> LPWSTR = SymGetHomeDirectoryW;
        let sa: unsafe extern "win64" fn(HANDLE, LPCSTR) -> LPSTR = SymSetHomeDirectory;
        let sw: unsafe extern "win64" fn(HANDLE, LPCWSTR) -> LPWSTR = SymSetHomeDirectoryW;
        let ia: unsafe extern "win64" fn(HANDLE, LPCSTR) -> BOOL = SymSrvIsStore;
        let iw: unsafe extern "win64" fn(HANDLE, LPCWSTR) -> BOOL = SymSrvIsStoreW;
        let fa: unsafe extern "win64" fn(HANDLE, LPCSTR, LPCSTR, u32, LPSTR, usize, LPSTR, usize) -> BOOL =
            SymGetSymbolFile;
        let fw: unsafe extern "win64" fn(
            HANDLE,
            LPCWSTR,
            LPCWSTR,
            u32,
            LPWSTR,
            usize,
            LPWSTR,
            usize,
        ) -> BOOL = SymGetSymbolFileW;
        for (name, target) in [
            ("SymGetHomeDirectory", ga as *const ()),
            ("SymGetHomeDirectoryW", gw as *const ()),
            ("SymSetHomeDirectory", sa as *const ()),
            ("SymSetHomeDirectoryW", sw as *const ()),
            ("SymSrvIsStore", ia as *const ()),
            ("SymSrvIsStoreW", iw as *const ()),
            ("SymGetSymbolFile", fa as *const ()),
            ("SymGetSymbolFileW", fw as *const ()),
        ] {
            assert_eq!(crate::lookup("dbghelp.dll", name), Some(target));
        }
    }
}
