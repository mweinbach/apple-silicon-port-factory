//! Source index metadata for explicitly supplied SRCSRV streams.
//!
//! Microsoft DbgHelp.h defines the ABI. Microsoft "Language Specification 1"
//! describes the data block and VAR1 through VAR10. Wine 12.0-rc2 leaves
//! these functions unimplemented in dlls/dbghelp/{source.c,dbghelp.spec}.
//!
//! A stream belongs to one loaded module. It is never persisted to a PDB.
//! "Source Server and Source Indexing" permits a hit on a target that is
//! already present. Only explicit guest cache paths are checked, by metadata
//! alone. No provider, process environment or command is evaluated.

use super::callbacks::callable;
use super::module_file::read_limited;
use super::paths_local::{absolute_local, explicit_local, local_component, store_file, write_path, Unit};
use super::source_lines::with_session;
use super::SymState;
use crate::kernel32::memory::inaccessible;
use crate::types::*;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

const MAX_STREAM: usize = 16 * 1024 * 1024;
const MAX_LINE: usize = 32768;
const MAX_KEY: usize = 128;
const MAX_ENTRIES: usize = 1 << 17;
const MAX_VARIABLES: usize = 4096;
const TOKEN_SIZE: usize = 24;
type Token = [u8; TOKEN_SIZE];
type Result<T> = std::result::Result<T, DWORD>;

fn finish(result: Result<()>) -> BOOL {
    match result {
        Ok(()) => TRUE,
        Err(error) => {
            crate::teb::set_last_error(error);
            FALSE
        }
    }
}

// A token is a copyable opaque byte sequence, never a pointer to a Rust
// object. The generation changes on every replacement, unload and reload.
// Resolve a token only against a live index in the supplied session.
fn token(base: u64, generation: u64, row: usize) -> Token {
    let mut bytes = [0u8; TOKEN_SIZE];
    bytes[..4].copy_from_slice(b"SRC1");
    bytes[4..8].copy_from_slice(&(row as u32).to_le_bytes());
    bytes[8..16].copy_from_slice(&base.to_le_bytes());
    bytes[16..].copy_from_slice(&generation.to_le_bytes());
    bytes
}

pub(super) struct SourceIndex {
    generation: u64,
    paths: HashMap<String, usize>,
    definitions: HashMap<String, String>,
    rows: Vec<String>,
    tokens: Vec<Token>,
}

#[derive(PartialEq, Eq, Clone, Copy)]
enum Section {
    Start,
    Ini,
    Variables,
    Files,
    End,
}

fn variable(s: &str) -> Option<usize> {
    let suffix = s.strip_prefix("VAR")?;
    if suffix == "10" {
        return Some(9);
    }
    match suffix.as_bytes() {
        [n @ b'1'..=b'9'] => Some((n - b'1') as usize),
        _ => None,
    }
}

// A VAR1 file name is metadata from the index. It need not exist on this
// machine. Compare full source specifications, without a basename fallback,
// environment expansion, directory enumeration or filesystem access.
fn path_key(name: &str) -> Result<String> {
    if !matches!(name.as_bytes(), [d, b':', b'\\' | b'/', ..] if d.is_ascii_alphabetic())
        || name.len() == 3
        || name.contains('%')
    {
        return Err(err::ERROR_INVALID_NAME);
    }
    for part in name[3..].split(['\\', '/']) {
        local_component(part)?;
    }
    Ok(name.replace('/', "\\").to_ascii_lowercase())
}

impl SourceIndex {
    fn parse(base: u64, input: &[u8]) -> Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let input = input.strip_suffix(&[0]).unwrap_or(input);
        let text = std::str::from_utf8(input).map_err(|_| err::ERROR_NO_UNICODE_TRANSLATION)?;
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        if text.contains('\0') {
            return Err(err::ERROR_INVALID_DATA);
        }
        let mut definitions = HashMap::new();
        let mut rows = Vec::new();
        let mut paths = HashMap::new();
        let mut section = Section::Start;
        for line in text.lines().filter(|s| !s.is_empty()) {
            if line.len() > MAX_LINE || line.contains('\r') {
                return Err(err::ERROR_INVALID_DATA);
            }
            if line.get(..7).is_some_and(|s| s.eq_ignore_ascii_case("SRCSRV:")) {
                let heading = line[7..].trim_matches([' ', '\t', '-']).to_ascii_lowercase();
                section = match (section, heading.as_str()) {
                    (Section::Start, "ini") => Section::Ini,
                    (Section::Ini, "variables") => Section::Variables,
                    (Section::Variables, "source files") => Section::Files,
                    (Section::Files, "end") => Section::End,
                    _ => return Err(err::ERROR_INVALID_DATA),
                };
                continue;
            }
            match section {
                Section::Ini | Section::Variables => {
                    let (key, value) = line.split_once('=').ok_or(err::ERROR_INVALID_DATA)?;
                    let key = key.trim().to_ascii_uppercase();
                    if key.is_empty()
                        || key.len() > MAX_KEY
                        || key.contains('%')
                        || key.bytes().any(|c| c < 32)
                        || (key == "VERSION" && section != Section::Ini)
                        || (key == "SRCSRVTRG" && section != Section::Variables)
                        || variable(&key).is_some()
                        || definitions.len() >= MAX_VARIABLES
                    {
                        return Err(err::ERROR_INVALID_DATA);
                    }
                    // Deliberately discard command and environment directives.
                    if matches!(key.as_str(), "SRCSRVCMD" | "SRCSRVENV" | "TARG") {
                        continue;
                    }
                    if definitions.insert(key, value.to_owned()).is_some() {
                        return Err(err::ERROR_INVALID_DATA);
                    }
                }
                Section::Files => {
                    let mut fields = line.split('*');
                    let path = path_key(fields.next().ok_or(err::ERROR_INVALID_DATA)?)?;
                    if fields.count() > 9 || rows.len() >= MAX_ENTRIES {
                        return Err(err::ERROR_INVALID_DATA);
                    }
                    // Enumerate all entries. A direct query returns the first
                    // matching row in the caller's stream.
                    paths.entry(path).or_insert(rows.len());
                    rows.push(line.to_owned());
                }
                Section::Start | Section::End => return Err(err::ERROR_INVALID_DATA),
            }
        }
        if section != Section::End || definitions.get("SRCSRVTRG").is_none_or(String::is_empty) {
            return Err(err::ERROR_INVALID_DATA);
        }
        match definitions.get("VERSION").map(|s| s.trim()) {
            Some("1" | "2") => {}
            None => return Err(err::ERROR_INVALID_DATA),
            _ => {
                log::warn!("dbghelp!SymAddSourceStream supports SRCSRV metadata versions 1 and 2");
                return Err(err::ERROR_NOT_SUPPORTED);
            }
        }
        let generation = NEXT
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
            .map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
        let tokens = (0..rows.len()).map(|row| token(base, generation, row)).collect();
        Ok(Self { generation, paths, definitions, rows, tokens })
    }

    fn value(&self, row: usize, key: &str) -> Result<String> {
        let row = self.rows.get(row).ok_or(err::ERROR_INVALID_HANDLE)?;
        let mut fields = [None; 10];
        for (slot, value) in fields.iter_mut().zip(row.split('*')) {
            *slot = Some(value);
        }
        let field = |index: usize| {
            let text = fields[index].ok_or(err::ERROR_NOT_FOUND)?;
            // Nested expressions, including references to environment
            // variables and SrcSrv functions, are outside this subset.
            if text.contains('%') {
                return Err(err::ERROR_NOT_SUPPORTED);
            }
            Ok(text)
        };
        let key = key.to_ascii_uppercase();
        if let Some(index) = variable(&key) {
            return field(index).map(str::to_owned);
        }
        if matches!(key.as_str(), "TARG" | "SRCSRVCMD" | "SRCSRVENV" | "FNVAR" | "FNFILE" | "FNBKSL") {
            return Err(err::ERROR_NOT_SUPPORTED);
        }
        let mut rest = self.definitions.get(&key).ok_or(err::ERROR_NOT_FOUND)?.as_str();
        let mut result = String::new();
        while let Some((literal, expr)) = rest.split_once('%') {
            let (name, tail) = expr.split_once('%').ok_or(err::ERROR_INVALID_DATA)?;
            let slot = variable(&name.to_ascii_uppercase()).ok_or(err::ERROR_NOT_SUPPORTED)?;
            let text = field(slot)?;
            if result.len() + literal.len() + text.len() > MAX_LINE {
                return Err(err::ERROR_BAD_LENGTH);
            }
            result.push_str(literal);
            result.push_str(text);
            rest = tail;
        }
        if result.len() + rest.len() > MAX_LINE {
            return Err(err::ERROR_BAD_LENGTH);
        }
        result.push_str(rest);
        Ok(result)
    }

    // Keep the cache directory literal. Only complete suffix components
    // may come from a VAR2..VAR10 record field. VAR1 is a build-time path,
    // never an instruction to consult that filesystem. Validate both the
    // template and the expanded suffix before consulting guest metadata.
    fn existing_target(&self, row: usize) -> Result<String> {
        let template = self.definitions.get("SRCSRVTRG").ok_or(err::ERROR_NOT_FOUND)?;
        let literal = template.split('%').next().unwrap_or_default();
        let split = literal.rfind(['\\', '/']).filter(|&n| n > 3).ok_or(err::ERROR_NOT_SUPPORTED)?;
        let prefix = &template[..split];
        if prefix.get(3..).is_none_or(|s| s.split(['\\', '/']).any(str::is_empty)) {
            return Err(err::ERROR_INVALID_NAME);
        }
        let root = explicit_local(prefix)?;
        for part in template[split + 1..].split(['\\', '/']) {
            if part.contains('%') {
                let field = part
                    .strip_prefix('%')
                    .and_then(|name| name.strip_suffix('%'))
                    .and_then(|name| variable(&name.to_ascii_uppercase()));
                if !matches!(field, Some(1..=9)) {
                    return Err(err::ERROR_NOT_SUPPORTED);
                }
            }
        }
        let target = self.value(row, "SRCSRVTRG")?;
        let suffix = target[split + 1..].replace('/', "\\");
        if suffix.contains(';') {
            return Err(err::ERROR_INVALID_NAME);
        }
        store_file(&root, &suffix).map_err(|e| match e {
            err::ERROR_PATH_NOT_FOUND => err::ERROR_FILE_NOT_FOUND,
            _ => e,
        })
    }
}

fn module(state: &SymState, base: u64) -> Result<()> {
    if state.modules.iter().any(|m| m.base == base) {
        Ok(())
    } else {
        Err(err::ERROR_MOD_NOT_FOUND)
    }
}

fn index(process: HANDLE, base: u64) -> Result<Arc<SourceIndex>> {
    with_session(process, |state| {
        module(state, base)?;
        state.records.get(&base).and_then(|s| s.source_index.clone()).ok_or(err::ERROR_NOT_FOUND)
    })
}

fn copy_input(pointer: *const u8, output: &mut [u8]) -> Result<()> {
    if pointer.is_null()
        || inaccessible(pointer as usize, output.len(), false).is_some()
        || !crate::crash::safe_read(pointer as u64, output)
    {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    Ok(())
}

unsafe fn add<T: Unit>(
    process: HANDLE,
    base: u64,
    file: *const T,
    buffer: *mut u8,
    size: usize,
) -> Result<()> {
    if buffer.is_null() && file.is_null() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    with_session(process, |state| module(state, base))?;
    // The buffer takes precedence even if the StreamFile pointer is invalid.
    let bytes = if !buffer.is_null() {
        if size == 0 || size > MAX_STREAM {
            return Err(err::ERROR_BAD_LENGTH);
        }
        let mut bytes = vec![0u8; size];
        copy_input(buffer, &mut bytes)?;
        bytes
    } else {
        let name = T::input(file)?;
        if name.contains('%') {
            return Err(err::ERROR_INVALID_NAME);
        }
        read_limited(&absolute_local(&name)?, MAX_STREAM as u64)?
    };
    // Parse before replacing the previous stream. Neither I/O nor user
    // callbacks run while the DbgHelp session mutex is held.
    let source_index = Arc::new(SourceIndex::parse(base, &bytes)?);
    with_session(process, |state| {
        module(state, base)?;
        state.records.entry(base).or_default().source_index = Some(source_index);
        Ok(())
    })
}

pub unsafe extern "win64" fn SymAddSourceStream(
    process: HANDLE,
    base: u64,
    file: LPCSTR,
    buffer: *mut u8,
    size: usize,
) -> BOOL {
    finish(add(process, base, file, buffer, size))
}

// The SDK defines the legacy unsuffixed entry and A with the same
// narrow stream filename, byte buffer and size_t count.
pub use SymAddSourceStream as SymAddSourceStreamA;

pub unsafe extern "win64" fn SymAddSourceStreamW(
    process: HANDLE,
    base: u64,
    file: LPCWSTR,
    buffer: *mut u8,
    size: usize,
) -> BOOL {
    finish(add(process, base, file, buffer, size))
}

unsafe fn from_spec<T: Unit>(
    process: HANDLE,
    base: u64,
    spec: *const T,
) -> Result<(Arc<SourceIndex>, usize)> {
    if spec.is_null() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let file = path_key(&T::read(spec, MAX_LINE + 1)?)?;
    let stream = index(process, base)?;
    let row = *stream.paths.get(&file).ok_or(err::ERROR_FILE_NOT_FOUND)?;
    Ok((stream, row))
}

unsafe fn lookup<T: Unit>(
    process: HANDLE,
    base: u64,
    spec: *const T,
    out: *mut LPVOID,
    size: *mut DWORD,
) -> Result<()> {
    let pointer = out as usize;
    let count = size as usize;
    if out.is_null()
        || size.is_null()
        || inaccessible(pointer, size_of::<LPVOID>(), true).is_some()
        || inaccessible(count, size_of::<DWORD>(), true).is_some()
        || (pointer < count + size_of::<DWORD>() && count < pointer + size_of::<LPVOID>())
    {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let (stream, row) = from_spec(process, base, spec)?;
    let bytes = &stream.tokens[row];
    out.write_unaligned(bytes.as_ptr().cast_mut().cast());
    size.write_unaligned(bytes.len() as u32);
    Ok(())
}

pub unsafe extern "win64" fn SymGetSourceFileToken(
    process: HANDLE,
    base: u64,
    spec: LPCSTR,
    out: *mut LPVOID,
    size: *mut DWORD,
) -> BOOL {
    finish(lookup(process, base, spec, out, size))
}

pub unsafe extern "win64" fn SymGetSourceFileTokenW(
    process: HANDLE,
    base: u64,
    spec: LPCWSTR,
    out: *mut LPVOID,
    size: *mut DWORD,
) -> BOOL {
    finish(lookup(process, base, spec, out, size))
}

fn from_token(process: HANDLE, address: LPVOID) -> Result<(Arc<SourceIndex>, usize)> {
    let mut bytes = [0u8; TOKEN_SIZE];
    copy_input(address.cast(), &mut bytes)?;
    if &bytes[..4] != b"SRC1" {
        return Err(err::ERROR_INVALID_HANDLE);
    }
    let row = u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize;
    let base = u64::from_le_bytes(bytes[8..16].try_into().unwrap());
    let stream = index(process, base)?;
    if row >= stream.rows.len() || token(base, stream.generation, row) != bytes {
        return Err(err::ERROR_INVALID_HANDLE);
    }
    Ok((stream, row))
}

unsafe fn output<T: Unit>(text: &str, out: *mut T, size: DWORD) -> Result<()> {
    if out.is_null() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let data = T::encode(text);
    if data.len() > size as usize {
        return Err(err::ERROR_INSUFFICIENT_BUFFER);
    }
    if inaccessible(out as usize, std::mem::size_of_val(&data[..]), true).is_some() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    write_path(out, &data);
    Ok(())
}

unsafe fn value<T: Unit>(
    process: HANDLE,
    address: LPVOID,
    key: *const T,
    out: *mut T,
    size: DWORD,
) -> Result<()> {
    if key.is_null() || out.is_null() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let (stream, row) = from_token(process, address)?;
    let key = T::read(key, MAX_KEY + 1)?;
    if key.is_empty() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let expanded = stream.value(row, &key).inspect_err(|error| {
        if *error == err::ERROR_NOT_SUPPORTED {
            log::warn!(
                "dbghelp!SymGetSourceVarFromToken supports literal metadata and VAR1 through VAR10 only"
            );
        }
    })?;
    output(&expanded, out, size)
}

pub unsafe extern "win64" fn SymGetSourceVarFromToken(
    process: HANDLE,
    address: LPVOID,
    _params: LPCSTR,
    key: LPCSTR,
    out: LPSTR,
    size: DWORD,
) -> BOOL {
    finish(value(process, address, key, out, size))
}

pub unsafe extern "win64" fn SymGetSourceVarFromTokenW(
    process: HANDLE,
    address: LPVOID,
    _params: LPCWSTR,
    key: LPCWSTR,
    out: LPWSTR,
    size: DWORD,
) -> BOOL {
    finish(value(process, address, key, out, size))
}

unsafe fn cached<T: Unit>(entry: Result<(Arc<SourceIndex>, usize)>, out: *mut T, size: DWORD) -> BOOL {
    let resolve = || -> Result<()> {
        if out.is_null() {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        let (stream, row) = entry?;
        let path = stream.existing_target(row).inspect_err(|e| {
            if *e == err::ERROR_NOT_SUPPORTED {
                log::warn!("dbghelp!SymGetSourceFile supports only explicit, existing guest-local targets");
            }
        })?;
        output(&path, out, size)
    };
    finish(resolve())
}

pub unsafe extern "win64" fn SymGetSourceFile(
    process: HANDLE,
    base: u64,
    _params: LPCSTR,
    spec: LPCSTR,
    out: LPSTR,
    size: DWORD,
) -> BOOL {
    cached(from_spec(process, base, spec), out, size)
}

pub unsafe extern "win64" fn SymGetSourceFileW(
    process: HANDLE,
    base: u64,
    _params: LPCWSTR,
    spec: LPCWSTR,
    out: LPWSTR,
    size: DWORD,
) -> BOOL {
    cached(from_spec(process, base, spec), out, size)
}

pub unsafe extern "win64" fn SymGetSourceFileFromToken(
    process: HANDLE,
    address: LPVOID,
    _params: LPCSTR,
    out: LPSTR,
    size: DWORD,
) -> BOOL {
    cached(from_token(process, address), out, size)
}

pub unsafe extern "win64" fn SymGetSourceFileFromTokenW(
    process: HANDLE,
    address: LPVOID,
    _params: LPCWSTR,
    out: LPWSTR,
    size: DWORD,
) -> BOOL {
    cached(from_token(process, address), out, size)
}

pub unsafe extern "win64" fn SymEnumSourceFileTokens(process: HANDLE, base: u64, callback: LPCVOID) -> BOOL {
    let enumerate = || -> Result<()> {
        if !callable(callback) {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        let stream = index(process, base)?;
        for bytes in &stream.tokens {
            if !callable(callback) {
                return Err(err::ERROR_INVALID_PARAMETER);
            }
            // Isolate the shared tokens from callback writes. Retain the
            // snapshot if the callback replaces or unloads its own module.
            let mut copy = *bytes;
            if crate::call_guest8(
                callback as usize,
                copy.as_mut_ptr() as u64,
                copy.len() as u64,
                0,
                0,
                0,
                0,
                0,
                0,
            ) as BOOL
                == FALSE
            {
                break;
            }
        }
        Ok(())
    };
    finish(enumerate())
}

#[cfg(test)]
mod tests {
    use super::super::{
        module_file::SymLoadModuleEx,
        paths_local::{
            join,
            tests::{Fixture, Session, ROOT},
        },
        SymUnloadModule64,
    };
    use super::*;
    use std::cell::Cell;
    use std::ptr::{dangling, dangling_mut, null, null_mut};

    const BASE: u64 = 0x1_2750_0000;
    const DATA: &str = concat!(
        "SRCSRV: ini ------------------------------------------------\r\n",
        "VERSION=1\r\n",
        "VERCTRL=fixture\r\n",
        "SRCSRV: variables ------------------------------------------\r\n",
        "SRCSRVTRG=%targ%\\%var2%\\%fnfile%(%var1%)\r\n",
        "LABEL=%var2%/rev-%VAR4%\r\n",
        "INDIRECT=%LABEL%\r\n",
        "UNRELATED=%ProgramData%\r\n",
        "SRCSRV: source files ---------------------------------------\r\n",
        "C:\\Source\\same.c*first*src/same.c*4*5*6*7*8*9*ten\r\n",
        "C:\\Other\\same.c*second*other/same.c*8\r\n",
        "C:\\Source\\same.c*again*src/same.c*9\r\n",
        "SRCSRV: end ------------------------------------------------\r\n",
    );

    unsafe fn load(process: HANDLE) {
        assert_eq!(
            SymLoadModuleEx(
                process,
                null_mut(),
                c"src.dll".as_ptr().cast(),
                null(),
                BASE,
                0x2000,
                null_mut(),
                1
            ),
            BASE
        );
    }

    unsafe fn attached() -> Session {
        let session = Session::new("");
        let h = session.handle();
        load(h);
        let mut data = DATA.as_bytes().to_vec();
        assert_eq!(SymAddSourceStreamA(h, BASE, dangling(), data.as_mut_ptr(), data.len()), TRUE);
        data.fill(0);
        session
    }

    // Both output pointers have odd addresses. Copy the complete token via
    // its documented size before testing the by-value and stale cases.
    unsafe fn get(process: HANDLE, spec: &str) -> Token {
        let mut out = [0xa5u8; 16];
        let address = out.as_mut_ptr().add(1).cast::<LPVOID>();
        let size = out.as_mut_ptr().add(11).cast::<DWORD>();
        assert_eq!(SymGetSourceFileToken(process, BASE, u8::encode(spec).as_ptr(), address, size), TRUE);
        assert_eq!((out[0], out[9], out[10], out[15]), (0xa5, 0xa5, 0xa5, 0xa5));
        assert_eq!(size.read_unaligned() as usize, TOKEN_SIZE);
        let mut bytes = [0u8; TOKEN_SIZE];
        copy_input(address.read_unaligned().cast(), &mut bytes).unwrap();
        bytes
    }

    unsafe fn read(process: HANDLE, bytes: &mut Token, key: &str) -> Result<String> {
        let mut out = [0xa5u8; 65];
        if SymGetSourceVarFromToken(
            process,
            bytes.as_mut_ptr().cast(),
            dangling(),
            u8::encode(key).as_ptr(),
            out.as_mut_ptr(),
            64,
        ) == FALSE
        {
            assert_eq!(out, [0xa5; 65]);
            return Err(crate::teb::last_error());
        }
        assert_eq!(out[64], 0xa5);
        u8::read(out.as_ptr(), 64)
    }

    fn source_target(target: &str) -> String {
        DATA.replace(r"%targ%\%var2%\%fnfile%(%var1%)", target)
    }

    #[test]
    fn only_existing_guest_targets_resolve_by_full_spec_or_copied_token() {
        let f = Fixture::new();
        let expected = join(ROOT, r"cache\first\src\same.c");
        let mut data = source_target(&join(ROOT, r"cache\%var2%\%VAR3%")).into_bytes();
        unsafe {
            let session = attached();
            let h = session.handle();
            let spec = u8::encode(r"C:\Source\same.c");
            let mut stale = get(h, "c:/source/same.c");
            let mut out = [0xa5u8; 300];
            assert_eq!(SymGetSourceFile(h, BASE, null(), spec.as_ptr(), out.as_mut_ptr(), 300), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
            assert_eq!(SymAddSourceStream(h, BASE, null(), data.as_mut_ptr(), data.len()), TRUE);
            let mut copy = get(h, "c:/source/same.c");
            let token = copy.as_mut_ptr().cast();
            assert_eq!(SymGetSourceFileFromToken(h, token, null(), out.as_mut_ptr(), 300), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_FILE_NOT_FOUND);
            assert!(super::super::paths_local::local_directory(&join(ROOT, "cache")).is_err());
            f.file("cache/first/src/same.c", b"");
            assert_eq!(
                SymGetSourceFileFromToken(h, stale.as_mut_ptr().cast(), null(), out.as_mut_ptr(), 300),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            let n = u8::encode(&expected).len() as DWORD;
            assert_eq!(SymGetSourceFile(h, BASE, null(), spec.as_ptr(), out.as_mut_ptr(), n - 1), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(out, [0xa5; 300]);
            assert_eq!(SymGetSourceFile(h, BASE, dangling(), spec.as_ptr(), out.as_mut_ptr(), n), TRUE);
            assert_eq!(u8::read(out.as_ptr(), n as usize).unwrap(), expected);
            assert_eq!(out[n as usize], 0xa5);
            out.fill(0xa5);
            assert_eq!(SymGetSourceFileFromToken(h, token, dangling(), out.as_mut_ptr(), n), TRUE);
            assert_eq!(u8::read(out.as_ptr(), n as usize).unwrap(), expected);
            let wide = u16::encode(r"C:/source/same.c");
            out.fill(0xa5);
            let odd = out.as_mut_ptr().add(1).cast();
            assert_eq!(SymGetSourceFileW(h, BASE, null(), wide.as_ptr(), odd, n), TRUE);
            assert_eq!(u16::read(odd, n as usize).unwrap(), expected);
            assert_eq!((out[0], out[1 + 2 * n as usize]), (0xa5, 0xa5));
            out.fill(0xa5);
            assert_eq!(SymGetSourceFileFromTokenW(h, token, null(), odd, n - 1), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(out, [0xa5; 300]);
            assert_eq!(SymGetSourceFileFromTokenW(h, token, null(), odd, n), TRUE);
            assert_eq!(u16::read(odd, n as usize).unwrap(), expected);
            assert_eq!((out[0], out[1 + 2 * n as usize]), (0xa5, 0xa5));
            assert_eq!(SymGetSourceFileFromTokenW(h, token, null(), dangling_mut(), n), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(SymGetSourceFileW(h, BASE, null(), null(), odd, n), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
        }
    }

    #[test]
    fn cache_targets_never_follow_redirects_or_interpret_build_environment() {
        use super::super::paths_local::local_directory;
        let f = Fixture::new();
        f.file("cache/first/src/same.c", b"");
        f.file("elsewhere/src/same.c", b"");
        let parse = |s: &str| SourceIndex::parse(BASE, s.as_bytes()).unwrap();
        let data = source_target(&join(ROOT, r"cache\%var2%\%VAR3%"));
        let resolved = join(ROOT, r"cache\first\src\same.c");
        assert_eq!(parse(&source_target(&resolved)).existing_target(0), Ok(resolved));
        for target in [
            r"M:\%VAR2%\src\same.c",
            r"M:\DbgPaths\cache\%var1%",
            r"M:\DbgPaths\cache\%VAR2%-%VAR4%",
            r"M:\DbgPaths\cache\%ProgramData%",
            r"M:\DbgPaths\cache\..\elsewhere\src\same.c",
            r"\\server\cache\first\src\same.c",
            r"\\?\M:\DbgPaths\cache\first\src\same.c",
            "https://sources.invalid/%VAR2%",
        ] {
            assert!(parse(&source_target(target)).existing_target(0).is_err(), "{target}");
        }
        for field in ["..", "../elsewhere", "", "NUL", r"C:\", "a;b", "foo:bar", "%TEMP%", "one//two"] {
            assert!(parse(&data.replace("first", field)).existing_target(0).is_err(), "{field}");
        }
        let other = local_directory(&join(ROOT, "elsewhere")).unwrap();
        let cache = local_directory(&join(ROOT, "cache")).unwrap();
        std::os::unix::fs::symlink(&other, cache.join("link")).unwrap();
        assert!(parse(&data.replace("first", "link")).existing_target(0).is_err());
        let _nested = crate::path::tests::scoped_mount_for_test(&join(ROOT, r"cache\first"), &other);
        assert_eq!(parse(&data).existing_target(0), Err(err::ERROR_ACCESS_DENIED));
    }

    #[test]
    fn explicit_stream_is_owned_and_file_specs_ignore_only_case_and_slash_direction() {
        unsafe {
            let session = attached();
            let h = session.handle();
            let mut one = get(h, "c:/source/same.c");
            let mut two = get(h, r"C:\other\same.c");
            assert_eq!(read(h, &mut one, "var1").unwrap(), r"C:\Source\same.c");
            assert_eq!(read(h, &mut one, "VAR10").unwrap(), "ten");
            assert_eq!(read(h, &mut one, "VerCtrl").unwrap(), "fixture");
            assert_eq!(read(h, &mut one, "label").unwrap(), "first/rev-4");
            assert_eq!(read(h, &mut two, "LABEL").unwrap(), "second/rev-8");
            assert_eq!(read(h, &mut two, "VAR10"), Err(err::ERROR_NOT_FOUND));
            for bad in ["TARG", "UNRELATED", "SRCSRVTRG", "INDIRECT", "SRCSRVCMD", "SRCSRVENV"] {
                assert_eq!(read(h, &mut one, bad), Err(err::ERROR_NOT_SUPPORTED), "{bad}");
            }
            let mut token = dangling_mut();
            let mut count = 0x2222;
            for absent in [r"C:\unrelated\same.c", "same.c"] {
                assert_eq!(
                    SymGetSourceFileToken(h, BASE, u8::encode(absent).as_ptr(), &mut token, &mut count),
                    FALSE
                );
                assert_eq!(token, dangling_mut());
                assert_eq!(count, 0x2222);
            }
        }
    }

    #[test]
    fn explicit_guest_file_and_odd_wide_buffers_preserve_boundaries_and_session_isolation() {
        let f = Fixture::new();
        let wide = DATA.replace("same.c", "Δ.c").replace("first", "βγ").replace("VERSION=1", "VERSION=2");
        f.file("data/δ.txt", wide.as_bytes());
        unsafe {
            let session = Session::new(ROOT);
            let h = session.handle();
            load(h);
            let filename = u16::encode(&join(ROOT, r"data\δ.txt"));
            assert_eq!(SymAddSourceStreamW(h, BASE, filename.as_ptr(), null_mut(), usize::MAX), TRUE);
            f.file("data/δ.txt", b"changed after attachment");
            let name = u16::encode(r"C:\Source\Δ.c");
            let mut address = null_mut();
            let mut count = 0;
            assert_eq!(SymGetSourceFileTokenW(h, BASE, name.as_ptr(), &mut address, &mut count), TRUE);
            assert_eq!(count as usize, TOKEN_SIZE);
            let key = u16::encode("var2");
            let mut raw = [0xa5u8; 8];
            let dest = raw.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(SymGetSourceVarFromTokenW(h, address, null(), key.as_ptr(), dest, 2), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(raw, [0xa5; 8]);
            assert_eq!(SymGetSourceVarFromTokenW(h, address, null(), key.as_ptr(), dest, 3), TRUE);
            assert_eq!(u16::read(dest, 3).unwrap(), "βγ");
            assert_eq!((raw[0], raw[7]), (0xa5, 0xa5));

            let other = attached();
            let mut copied = get(h, r"C:\Source\Δ.c");
            assert_eq!(read(other.handle(), &mut copied, "VAR2"), Err(err::ERROR_INVALID_HANDLE));
            assert_eq!(read(h, &mut copied, "VAR2").unwrap(), "βγ");
            assert_eq!(SymUnloadModule64(h, BASE), TRUE);
            assert_eq!(read(h, &mut copied, "VAR2"), Err(err::ERROR_MOD_NOT_FOUND));
            load(h);
            assert_eq!(read(h, &mut copied, "VAR2"), Err(err::ERROR_NOT_FOUND));
        }
    }

    #[test]
    fn invalid_inputs_and_malformed_streams_do_not_replace_valid_metadata() {
        unsafe {
            let session = attached();
            let h = session.handle();
            let mut old = get(h, r"C:\Source\same.c");
            assert_eq!(SymAddSourceStream(h, BASE, null(), null_mut(), 0), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(SymAddSourceStream(h, BASE, null(), dangling_mut(), MAX_STREAM + 1), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_BAD_LENGTH);
            let mut tiny = [0u8; 1];
            assert_eq!(SymAddSourceStream(h, BASE, null(), tiny.as_mut_ptr(), (1usize << 32) + 1), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_BAD_LENGTH);
            assert_eq!(SymAddSourceStream(h, BASE, null(), dangling_mut(), 1), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(SymAddSourceStream(h, BASE + 1, null(), dangling_mut(), 1), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_MOD_NOT_FOUND);
            for bad in [
                DATA.replace("VERSION=1", ""),
                DATA.replace("VERSION=1", "VERSION=3"),
                DATA.replace("SRCSRVTRG=", "Missing="),
                DATA.replace("variables", "unknown"),
                DATA.replace("SRCSRV: end", "SRCSRV: ini"),
                DATA.replace("VERCTRL=fixture", "VAR1=invalid"),
                DATA.replace("ten", "ten*eleven"),
                DATA.replace("first", "fi\0rst"),
                DATA.replace(r"C:\Source", r"C:\..\other"),
            ] {
                let mut b = bad.into_bytes();
                assert_eq!(SymAddSourceStream(h, BASE, null(), b.as_mut_ptr(), b.len()), FALSE);
            }
            let file = u8::encode(r"C:\Source\same.c");
            let mut out = [0xa5u8; 12];
            assert_eq!(
                SymGetSourceFileToken(h, BASE, file.as_ptr(), out.as_mut_ptr().cast(), dangling_mut()),
                FALSE
            );
            assert_eq!(
                SymGetSourceFileToken(
                    h,
                    BASE,
                    file.as_ptr(),
                    out.as_mut_ptr().cast(),
                    out.as_mut_ptr().add(7).cast()
                ),
                FALSE
            );
            assert_eq!(out, [0xa5; 12]);
            assert_eq!(read(h, &mut old, "VAR2").unwrap(), "first");
            let mut b = DATA.replace("first", "new").into_bytes();
            b.push(0);
            assert_eq!(SymAddSourceStream(h, BASE, null(), b.as_mut_ptr(), b.len()), TRUE);
            assert_eq!(read(h, &mut old, "VAR2"), Err(err::ERROR_INVALID_HANDLE));
            let mut fresh = get(h, r"C:\Source\same.c");
            assert_eq!(read(h, &mut fresh, "VAR2").unwrap(), "new");
            fresh[4..8].fill(0xff);
            assert_eq!(read(h, &mut fresh, "VAR2"), Err(err::ERROR_INVALID_HANDLE));
        }
    }

    #[test]
    fn enumeration_preserves_stream_order_and_permits_reentrant_queries_and_unload() {
        thread_local! {
            static STATE: Cell<(usize, usize, usize)> = const { Cell::new((0,0,0)) };
        }
        unsafe extern "win64" fn visit(address: LPVOID, size: usize) -> BOOL {
            let (process, n, stop) = STATE.get();
            let h = process as HANDLE;
            let mut value = [0u8; 16];
            let expected = [b"first\0".as_slice(), b"second\0", b"again\0"];
            if n >= expected.len()
                || size != TOKEN_SIZE
                || SymGetSourceVarFromToken(
                    h,
                    address,
                    null(),
                    c"VAR2".as_ptr().cast(),
                    value.as_mut_ptr(),
                    16,
                ) == FALSE
                || !value.starts_with(expected[n])
            {
                STATE.set((process, usize::MAX, stop));
                return FALSE;
            }
            address.cast::<u8>().write(0);
            STATE.set((process, n + 1, stop));
            if n + 1 == stop {
                if SymUnloadModule64(h, BASE) == FALSE {
                    STATE.set((process, usize::MAX, stop));
                }
                return FALSE;
            }
            TRUE
        }
        unsafe {
            let session = attached();
            let h = session.handle();
            let cb = visit as LPCVOID;
            crate::register_native_va(cb as u64, cb as usize);
            assert_eq!(SymEnumSourceFileTokens(h, BASE, null()), FALSE);
            assert_eq!(SymEnumSourceFileTokens(h, BASE, dangling()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            STATE.set((h as usize, 0, 0));
            assert_eq!(SymEnumSourceFileTokens(h, BASE, cb), TRUE);
            assert_eq!(STATE.get().1, 3);
            let mut first = get(h, r"C:\Source\same.c");
            assert_eq!(read(h, &mut first, "VAR2").unwrap(), "first");
            STATE.set((h as usize, 0, 2));
            assert_eq!(SymEnumSourceFileTokens(h, BASE, cb), TRUE);
            assert_eq!(STATE.get().1, 2);
            assert_eq!(SymEnumSourceFileTokens(h, BASE, cb), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_MOD_NOT_FOUND);
        }
    }

    #[test]
    fn source_token_abi_uses_pointer_sized_counts_and_six_argument_variable_queries() {
        type Add<T> = unsafe extern "win64" fn(HANDLE, u64, *const T, *mut u8, usize) -> BOOL;
        type Get<T> = unsafe extern "win64" fn(HANDLE, u64, *const T, *mut LPVOID, *mut DWORD) -> BOOL;
        type Value<T> = unsafe extern "win64" fn(HANDLE, LPVOID, *const T, *const T, *mut T, DWORD) -> BOOL;
        type File<T> = unsafe extern "win64" fn(HANDLE, u64, *const T, *const T, *mut T, DWORD) -> BOOL;
        type Cached<T> = unsafe extern "win64" fn(HANDLE, LPVOID, *const T, *mut T, DWORD) -> BOOL;
        let add: Add<u8> = SymAddSourceStream;
        let a: Add<u8> = SymAddSourceStreamA;
        assert_eq!(add as *const (), a as *const ());
        let w: Add<u16> = SymAddSourceStreamW;
        let gt: Get<u8> = SymGetSourceFileToken;
        let gw: Get<u16> = SymGetSourceFileTokenW;
        let va: Value<u8> = SymGetSourceVarFromToken;
        let vw: Value<u16> = SymGetSourceVarFromTokenW;
        let fa: File<u8> = SymGetSourceFile;
        let fw: File<u16> = SymGetSourceFileW;
        let ca: Cached<u8> = SymGetSourceFileFromToken;
        let cw: Cached<u16> = SymGetSourceFileFromTokenW;
        let en: unsafe extern "win64" fn(HANDLE, u64, LPCVOID) -> BOOL = SymEnumSourceFileTokens;
        for (name, address) in [
            ("SymAddSourceStream", add as *const ()),
            ("SymAddSourceStreamA", a as *const ()),
            ("SymAddSourceStreamW", w as *const ()),
            ("SymGetSourceFileToken", gt as *const ()),
            ("SymGetSourceFileTokenW", gw as *const ()),
            ("SymGetSourceVarFromToken", va as *const ()),
            ("SymGetSourceVarFromTokenW", vw as *const ()),
            ("SymGetSourceFile", fa as *const ()),
            ("SymGetSourceFileW", fw as *const ()),
            ("SymGetSourceFileFromToken", ca as *const ()),
            ("SymGetSourceFileFromTokenW", cw as *const ()),
            ("SymEnumSourceFileTokens", en as *const ()),
        ] {
            assert_eq!(crate::lookup("dbghelp.dll", name), Some(address), "{name}");
        }
    }
}
