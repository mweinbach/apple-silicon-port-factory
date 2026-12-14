//! Read-only setup information file handles, line traversal and typed fields.
//! Adapted from Wine 12.0-rc2 dlls/setupapi/parser.c and include/setupapi.h.
//! Copyright (C) 2002, 2005 Alexandre Julliard for CodeWeavers.
//! LGPL-2.1-or-later. Parsing an INF never executes its install directives.
use super::cfgmgr::{copy_units, Unit};
use super::*;
use crate::kernel32::sysinfo::{SYSTEM_DIR, WINDOWS_DIR};
use crate::types::err::ERROR_NOT_ENOUGH_MEMORY;
use std::io::Read;
use std::sync::atomic::{AtomicUsize, Ordering};

pub(super) mod actions;
pub(super) mod driver_scan;
pub(super) mod file_log;
pub(super) mod media;
pub(super) mod store;
mod parse;
mod query;
pub use query::{
    SetupDiGetActualSectionToInstallA, SetupDiGetActualSectionToInstallExA,
    SetupDiGetActualSectionToInstallExW, SetupDiGetActualSectionToInstallW, SetupDiGetINFClassA,
    SetupDiGetINFClassW, SetupGetInfFileListA, SetupGetInfFileListW, SetupGetSourceFileLocationA,
    SetupGetSourceFileLocationW, SetupGetSourceFileSizeA, SetupGetSourceFileSizeW,
    SetupGetSourceInfoA, SetupGetSourceInfoW, SetupGetTargetPathA, SetupGetTargetPathW,
    SetupSetDirectoryIdA, SetupSetDirectoryIdW,
};
mod info;
pub use info::{
    SetupGetInfInformationA, SetupGetInfInformationW, SetupQueryInfFileInformationA,
    SetupQueryInfFileInformationW, SetupQueryInfOriginalFileInformationA,
    SetupQueryInfOriginalFileInformationW, SetupQueryInfVersionInformationA,
    SetupQueryInfVersionInformationW,
};
use parse::{InfFile, Line};

type Api<T> = Result<T, u32>;
type Files = Vec<Arc<InfFile>>;
const SECTION_NOT_FOUND: u32 = 0xe000_0101;
const LINE_NOT_FOUND: u32 = 0xe000_0102;
const MAX_INF_BYTES: u64 = 16 * 1024 * 1024;

#[repr(C)]
#[derive(Copy, Clone)]
struct Context {
    root: usize,
    current: usize,
    section: u32,
    line: u32,
}

// INFCONTEXT contains two opaque identifiers. Never dereference a guest-supplied
// identifier or use an unvalidated section index to select an appended file.
fn next_id() -> usize {
    static NEXT: AtomicUsize = AtomicUsize::new(0x494e_0001);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

fn table() -> &'static Mutex<HashMap<usize, Files>> {
    static TABLE: OnceLock<Mutex<HashMap<usize, Files>>> = OnceLock::new();
    TABLE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn files(h: HANDLE) -> Api<Files> {
    table()
        .lock()
        .unwrap()
        .get(&(h as usize))
        .cloned()
        .ok_or(ERROR_INVALID_HANDLE)
}

fn result(status: Api<()>) -> BOOL {
    set_err(status.err().unwrap_or(0));
    status.is_ok() as BOOL
}

unsafe fn emit<T: Unit>(data: &[T], dst: *mut T, cap: u32, needed: *mut u32) -> Api<()> {
    let size = u32::try_from(data.len()).map_err(|_| ERROR_NOT_ENOUGH_MEMORY)?;
    if !needed.is_null() {
        needed.write_unaligned(size);
    }
    if !dst.is_null() {
        if cap < size {
            return Err(ERROR_INSUFFICIENT_BUFFER);
        }
        copy_units(dst, data);
    }
    Ok(())
}

unsafe fn emit_string<T: Unit>(text: &str, dst: *mut T, cap: u32, needed: *mut u32) -> Api<()> {
    let mut units = T::encode(text);
    units.push(T::default());
    emit(&units, dst, cap, needed)
}

fn read_inf(
    name: &str,
    class: Option<&str>,
    style: u32,
    reverse: bool,
) -> Result<InfFile, (u32, u32)> {
    let names = if name.contains(['\\', '/']) || name.as_bytes().get(1) == Some(&b':') {
        vec![crate::path::absolute(name)]
    } else {
        let mut names = vec![
            format!(r"{}\inf\{}", WINDOWS_DIR, name),
            format!(r"{}\{}", SYSTEM_DIR, name),
        ];
        if reverse {
            names.reverse();
        }
        names
    };
    for filename in names {
        let Some(host) = crate::path::to_host(&filename) else {
            continue;
        };
        let metadata = match std::fs::metadata(&host) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => return Err((5, 0)),
        };
        if !metadata.is_file() {
            return Err((5, 0));
        }
        if metadata.len() > MAX_INF_BYTES {
            return Err((8, 0));
        }
        let file = std::fs::File::open(host).map_err(|_| (5u32, 0u32))?;
        let mut bytes = Vec::new();
        file.take(MAX_INF_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| (30u32, 0u32))?;
        if bytes.len() as u64 > MAX_INF_BYTES {
            return Err((8, 0));
        }
        return InfFile::parse(filename, &bytes, class, style);
    }
    Err((2, 0))
}

unsafe fn load(name: &str, class: Option<&str>, style: u32, line: *mut u32) -> Api<InfFile> {
    let file = read_inf(name, class, style, false);
    if !line.is_null() {
        line.write_unaligned(file.as_ref().err().map_or(0, |(_, l)| *l));
    }
    file.map_err(|(err, _)| err)
}

unsafe fn open<T: Unit>(name: *const T, class: *const T, style: u32, line: *mut u32) -> HANDLE {
    let Some(name) = T::input(name) else {
        set_err(ERROR_INVALID_PARAMETER);
        return INVALID_HANDLE_VALUE;
    };
    match load(&name, T::input(class).as_deref(), style, line) {
        Ok(file) => {
            let id = file.id;
            table().lock().unwrap().insert(id, vec![Arc::new(file)]);
            set_err(0);
            id as HANDLE
        }
        Err(e) => {
            set_err(e);
            INVALID_HANDLE_VALUE
        }
    }
}

pub unsafe extern "win64" fn SetupOpenInfFileA(
    name: LPCSTR,
    class: LPCSTR,
    style: u32,
    line: *mut u32,
) -> HANDLE {
    open(name, class, style, line)
}
pub unsafe extern "win64" fn SetupOpenInfFileW(
    name: LPCWSTR,
    class: LPCWSTR,
    style: u32,
    line: *mut u32,
) -> HANDLE {
    open(name, class, style, line)
}
pub unsafe extern "win64" fn SetupOpenMasterInf() -> HANDLE {
    let name = crate::strings::to_wide_z(&format!(r"{}\inf\layout.inf", WINDOWS_DIR));
    open(name.as_ptr(), std::ptr::null(), 2, std::ptr::null_mut())
}
pub extern "win64" fn SetupCloseInfFile(h: HANDLE) {
    table().lock().unwrap().remove(&(h as usize));
}

fn select(
    files: &[Arc<InfFile>],
    name: &str,
    key: Option<&str>,
    mut nth: usize,
    after: Option<Context>,
) -> Api<Context> {
    let root = files.first().ok_or(ERROR_INVALID_HANDLE)?.id;
    let start = match after {
        Some(ctx) => files
            .iter()
            .position(|f| f.id == ctx.current)
            .ok_or(ERROR_INVALID_HANDLE)?,
        None => 0,
    };
    for file in &files[start..] {
        let Some(section) = file.section_index(name) else {
            continue;
        };
        let skip = after
            .filter(|ctx| ctx.current == file.id)
            .map_or(0, |ctx| ctx.line as usize + 1);
        for (line, entry) in file.sections[section].lines.iter().enumerate().skip(skip) {
            if key.is_some_and(|k| !file.matches(entry, k)) {
                continue;
            }
            if nth == 0 {
                return Ok(Context {
                    root,
                    current: file.id,
                    section: section as u32,
                    line: line as u32,
                });
            }
            nth -= 1;
        }
    }
    Err(LINE_NOT_FOUND)
}

fn resolve(files: &[Arc<InfFile>], ctx: Context) -> Api<(&InfFile, &Line)> {
    let file = files
        .iter()
        .find(|f| f.id == ctx.current)
        .ok_or(ERROR_INVALID_HANDLE)?;
    let line = file
        .sections
        .get(ctx.section as usize)
        .and_then(|s| s.lines.get(ctx.line as usize))
        .ok_or(LINE_NOT_FOUND)?;
    Ok((file, line))
}

unsafe fn context(input: *const u8) -> Api<(Files, Context)> {
    if input.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let ctx = input.cast::<Context>().read_unaligned();
    let files = files(ctx.root as HANDLE)?;
    resolve(&files, ctx)?;
    Ok((files, ctx))
}

unsafe fn write_context(out: *mut u8, ctx: Context) -> Api<()> {
    if out.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    out.cast::<Context>().write_unaligned(ctx);
    Ok(())
}

unsafe fn append<T: Unit>(name: *const T, h: HANDLE, line: *mut u32) -> Api<()> {
    let snapshot = files(h)?;
    let append_one = |name: &str| -> Api<()> {
        let mut child = load(name, None, 2, line)?;
        child.user_dirs = snapshot[0].user_dirs.clone();
        let mut table = table().lock().unwrap();
        let files = table.get_mut(&(h as usize)).ok_or(ERROR_INVALID_HANDLE)?;
        // Bound the entire open graph, including repeated LayoutFile entries.
        // Checking under the handle lock also covers concurrent appends.
        if files.len() >= 256
            || files.iter().map(|f| f.input_bytes).sum::<usize>() + child.input_bytes
                > 4 * MAX_INF_BYTES as usize
            || files.iter().map(|f| f.entry_count).sum::<usize>() + child.entry_count
                > 2 * parse::MAX_ENTRIES
        {
            return Err(ERROR_NOT_ENOUGH_MEMORY);
        }
        files.push(Arc::new(child));
        Ok(())
    };
    if let Some(name) = T::input(name) {
        return append_one(&name);
    }
    let ctx = select(&snapshot, "Version", Some("LayoutFile"), 0, None)?;
    let (file, layout) = resolve(&snapshot, ctx)?;
    // Expand lazily. A missing first file must not allocate descriptions
    // for the rest of a possibly very long list.
    for field in &layout.values {
        append_one(&file.expand(&field.text))?;
    }
    Ok(())
}
pub unsafe extern "win64" fn SetupOpenAppendInfFileA(
    name: LPCSTR,
    h: HANDLE,
    line: *mut u32,
) -> BOOL {
    result(append(name, h, line))
}
pub unsafe extern "win64" fn SetupOpenAppendInfFileW(
    name: LPCWSTR,
    h: HANDLE,
    line: *mut u32,
) -> BOOL {
    result(append(name, h, line))
}

unsafe fn enumerate<T: Unit>(
    h: HANDLE,
    index: u32,
    out: *mut T,
    capacity: u32,
    needed: *mut u32,
) -> Api<()> {
    let snapshot = files(h)?;
    let s = snapshot
        .iter()
        .flat_map(|f| f.sections.iter())
        .nth(index as usize)
        .ok_or(ERROR_NO_MORE_ITEMS)?;
    emit_string(&s.name, out, capacity, needed)?;
    if out.is_null() && capacity != 0 {
        return Err(ERROR_INVALID_USER_BUFFER);
    }
    Ok(())
}
pub unsafe extern "win64" fn SetupEnumInfSectionsA(
    h: HANDLE,
    index: u32,
    out: LPSTR,
    capacity: u32,
    needed: *mut u32,
) -> BOOL {
    result(enumerate(h, index, out, capacity, needed))
}
pub unsafe extern "win64" fn SetupEnumInfSectionsW(
    h: HANDLE,
    index: u32,
    out: LPWSTR,
    capacity: u32,
    needed: *mut u32,
) -> BOOL {
    result(enumerate(h, index, out, capacity, needed))
}

/// Return all unique section names in an open `HINF` (including appended files)
/// as a UTF-16 `MULTI_SZ` string (`sec1\0sec2\0...\0\0`).
/// Signature verified against MinGW-w64 `lib32/setupapi.def` (`SetupGetInfSections@16`).
pub unsafe extern "win64" fn SetupGetInfSections(
    h: HANDLE,
    out: LPWSTR,
    capacity: u32,
    needed: *mut u32,
) -> BOOL {
    result((|| {
        let snapshot = files(h)?;
        if out.is_null() && capacity != 0 {
            return Err(ERROR_INVALID_USER_BUFFER);
        }
        let mut units: Vec<u16> = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for f in &snapshot {
            for s in &f.sections {
                if seen.insert(s.name.to_ascii_lowercase()) {
                    units.extend(s.name.encode_utf16());
                    units.push(0);
                }
            }
        }
        if units.is_empty() {
            units.push(0);
        }
        units.push(0);
        emit(&units, out, capacity, needed)
    })())
}

unsafe fn line_count<T: Unit>(h: HANDLE, section: *const T) -> Api<i32> {
    let name = T::input(section).ok_or(ERROR_INVALID_PARAMETER)?;
    let mut count = None;
    for f in files(h)? {
        if let Some(index) = f.section_index(&name) {
            let n = f.sections[index].lines.len() as i32;
            count = Some(n.checked_add(count.unwrap_or(0)).ok_or(534u32)?);
        }
    }
    count.ok_or(SECTION_NOT_FOUND)
}
pub unsafe extern "win64" fn SetupGetLineCountA(h: HANDLE, section: LPCSTR) -> i32 {
    line_count(h, section)
        .inspect(|_| set_err(0))
        .unwrap_or_else(|e| {
            set_err(e);
            -1
        })
}
pub unsafe extern "win64" fn SetupGetLineCountW(h: HANDLE, section: LPCWSTR) -> i32 {
    line_count(h, section)
        .inspect(|_| set_err(0))
        .unwrap_or_else(|e| {
            set_err(e);
            -1
        })
}

unsafe fn find<T: Unit>(
    h: HANDLE,
    section: *const T,
    key: *const T,
    index: u32,
    out: *mut u8,
) -> Api<()> {
    let section = T::input(section).ok_or(ERROR_INVALID_PARAMETER)?;
    let ctx = select(
        &files(h)?,
        &section,
        T::input(key).as_deref(),
        index as usize,
        None,
    )?;
    write_context(out, ctx)
}
pub unsafe extern "win64" fn SetupGetLineByIndexA(
    h: HANDLE,
    section: LPCSTR,
    index: u32,
    out: *mut u8,
) -> BOOL {
    result(find(h, section, std::ptr::null(), index, out))
}
pub unsafe extern "win64" fn SetupGetLineByIndexW(
    h: HANDLE,
    section: LPCWSTR,
    index: u32,
    out: *mut u8,
) -> BOOL {
    result(find(h, section, std::ptr::null(), index, out))
}
pub unsafe extern "win64" fn SetupFindFirstLineA(
    h: HANDLE,
    section: LPCSTR,
    key: LPCSTR,
    out: *mut u8,
) -> BOOL {
    result(find(h, section, key, 0, out))
}
pub unsafe extern "win64" fn SetupFindFirstLineW(
    h: HANDLE,
    section: LPCWSTR,
    key: LPCWSTR,
    out: *mut u8,
) -> BOOL {
    result(find(h, section, key, 0, out))
}

unsafe fn next(input: *const u8, key: Option<&str>, out: *mut u8) -> Api<()> {
    let (files, ctx) = context(input)?;
    let (file, _) = resolve(&files, ctx)?;
    let name = &file.sections[ctx.section as usize].name;
    write_context(out, select(&files, name, key, 0, Some(ctx))?)
}
pub unsafe extern "win64" fn SetupFindNextLine(input: *const u8, out: *mut u8) -> BOOL {
    result(next(input, None, out))
}
pub unsafe extern "win64" fn SetupFindNextMatchLineA(
    input: *const u8,
    key: LPCSTR,
    out: *mut u8,
) -> BOOL {
    result(next(input, u8::input(key).as_deref(), out))
}
pub unsafe extern "win64" fn SetupFindNextMatchLineW(
    input: *const u8,
    key: LPCWSTR,
    out: *mut u8,
) -> BOOL {
    result(next(input, u16::input(key).as_deref(), out))
}

pub unsafe extern "win64" fn SetupGetFieldCount(input: *const u8) -> u32 {
    context(input)
        .and_then(|(files, ctx)| Ok(resolve(&files, ctx)?.1.values.len() as u32))
        .unwrap_or_else(|e| {
            set_err(e);
            0
        })
}

pub unsafe extern "win64" fn pSetupGetField(input: *const u8, index: u32) -> LPCWSTR {
    // Field buffers belong to the open INF and survive appending another file.
    context(input)
        .and_then(|(files, ctx)| {
            let (_, line) = resolve(&files, ctx)?;
            Ok(line.field(index).ok_or(ERROR_INVALID_PARAMETER)?.raw_wide())
        })
        .unwrap_or_else(|e| {
            set_err(e);
            std::ptr::null()
        })
}

unsafe fn get_string(input: *const u8, index: u32) -> Api<String> {
    let (files, ctx) = context(input)?;
    let (file, line) = resolve(&files, ctx)?;
    // Wine returns FALSE with LastError == 0 when an individual field is absent.
    let field = line.field(index).ok_or(0u32)?;
    Ok(file.expand(&field.text))
}
unsafe fn string_field<T: Unit>(
    input: *const u8,
    index: u32,
    out: *mut T,
    capacity: u32,
    needed: *mut u32,
) -> Api<()> {
    emit_string(&get_string(input, index)?, out, capacity, needed)
}
pub unsafe extern "win64" fn SetupGetStringFieldA(
    input: *const u8,
    index: u32,
    out: LPSTR,
    capacity: u32,
    needed: *mut u32,
) -> BOOL {
    result(string_field(input, index, out, capacity, needed))
}
pub unsafe extern "win64" fn SetupGetStringFieldW(
    input: *const u8,
    index: u32,
    out: LPWSTR,
    capacity: u32,
    needed: *mut u32,
) -> BOOL {
    result(string_field(input, index, out, capacity, needed))
}

fn parse_integer(value: &str) -> Api<i32> {
    if value.is_empty() {
        return Ok(0);
    }
    let value = value.trim_start();
    let negative = value.starts_with('-');
    let digits = value.strip_prefix(['+', '-']).unwrap_or(value);
    let (digits, radix) = if let Some(hex) = digits
        .strip_prefix("0x")
        .or_else(|| digits.strip_prefix("0X"))
    {
        (hex, 16)
    } else if digits.starts_with('0') {
        (digits, 8)
    } else {
        (digits, 10)
    };
    if digits.is_empty() {
        return Err(ERROR_INVALID_DATA);
    }
    let mut n = 0i32;
    for ch in digits.chars() {
        let d = ch.to_digit(radix).ok_or(ERROR_INVALID_DATA)? as i32;
        n = n
            .saturating_mul(radix as i32)
            .saturating_add(if negative { -d } else { d });
    }
    Ok(n)
}
pub unsafe extern "win64" fn SetupGetIntField(input: *const u8, index: u32, out: *mut i32) -> BOOL {
    if out.is_null() {
        return result(Err(ERROR_INVALID_PARAMETER));
    }
    result(
        get_string(input, index)
            .and_then(|s| parse_integer(&s))
            .map(|v| out.write_unaligned(v)),
    )
}

fn checked_tail(line: &Line, index: u32) -> Api<&[parse::Field]> {
    if index == 0 || index as usize > line.values.len() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    Ok(&line.values[index as usize - 1..])
}

unsafe fn binary(
    input: *const u8,
    index: u32,
    out: *mut u8,
    capacity: u32,
    needed: *mut u32,
) -> Api<()> {
    let (files, ctx) = context(input)?;
    let (_, line) = resolve(&files, ctx)?;
    let fields = checked_tail(line, index)?;
    let mut bytes = Vec::with_capacity(fields.len());
    for field in fields {
        let raw = &field.text;
        let hex = raw
            .strip_prefix("0x")
            .or_else(|| raw.strip_prefix("0X"))
            .unwrap_or(raw);
        let mut n = 0u8;
        for ch in hex.chars() {
            let digit = ch.to_digit(16).ok_or(ERROR_INVALID_DATA)? as u8;
            n = n.checked_mul(16).ok_or(ERROR_INVALID_DATA)? | digit;
        }
        bytes.push(n);
    }
    emit(&bytes, out, capacity, needed)
}
pub unsafe extern "win64" fn SetupGetBinaryField(
    input: *const u8,
    index: u32,
    out: *mut u8,
    capacity: u32,
    needed: *mut u32,
) -> BOOL {
    result(binary(input, index, out, capacity, needed))
}

// Expand into the caller's encoding incrementally, avoiding an allocation
// proportional to every repeated string substitution for size-only probes.
unsafe fn fields_text<T: Unit>(
    file: &InfFile,
    fields: &[parse::Field],
    multi: bool,
    out: *mut T,
    capacity: u32,
    needed: *mut u32,
) -> Api<()> {
    // First compute the exact length without collecting all substituted
    // strings, then copy a single field at a time. A guest-supplied capacity
    // must never determine the size of a host allocation.
    let comma = T::encode(",");
    let mut size = 1u32;
    for (i, field) in fields.iter().enumerate() {
        let expanded = file.expand(&field.text);
        if multi && expanded.is_empty() {
            break;
        }
        let count = T::encode(&expanded).len() as u32;
        size = size
            .checked_add(count + (multi || i != 0) as u32)
            .ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
    }
    if !needed.is_null() {
        needed.write_unaligned(size);
    }
    if out.is_null() {
        return Ok(());
    }
    if capacity < size {
        return Err(ERROR_INSUFFICIENT_BUFFER);
    }
    let mut pos = 0usize;
    for (i, field) in fields.iter().enumerate() {
        let expanded = file.expand(&field.text);
        if multi && expanded.is_empty() {
            break;
        }
        let units = T::encode(&expanded);
        // Recheck if user DIRIDs changed between the two passes.
        let end = pos + units.len() + (multi || i != 0) as usize;
        if end >= capacity as usize {
            return Err(ERROR_INSUFFICIENT_BUFFER);
        }
        if !multi && i != 0 {
            copy_units(out.add(pos), &comma);
            pos += 1;
        }
        copy_units(out.add(pos), &units);
        pos += units.len();
        if multi {
            out.add(pos).write_unaligned(T::default());
            pos += 1;
        }
    }
    out.add(pos).write_unaligned(T::default());
    if !needed.is_null() {
        needed.write_unaligned(pos as u32 + 1);
    }
    Ok(())
}

unsafe fn multi<T: Unit>(
    input: *const u8,
    index: u32,
    out: *mut T,
    capacity: u32,
    needed: *mut u32,
) -> Api<()> {
    let (files, ctx) = context(input)?;
    let (file, line) = resolve(&files, ctx)?;
    fields_text(
        file,
        checked_tail(line, index)?,
        true,
        out,
        capacity,
        needed,
    )
}
pub unsafe extern "win64" fn SetupGetMultiSzFieldA(
    input: *const u8,
    index: u32,
    out: LPSTR,
    capacity: u32,
    needed: *mut u32,
) -> BOOL {
    result(multi(input, index, out, capacity, needed))
}
pub unsafe extern "win64" fn SetupGetMultiSzFieldW(
    input: *const u8,
    index: u32,
    out: LPWSTR,
    capacity: u32,
    needed: *mut u32,
) -> BOOL {
    result(multi(input, index, out, capacity, needed))
}

unsafe fn line_text<T: Unit>(
    input: *const u8,
    h: HANDLE,
    section: *const T,
    key: *const T,
    out: *mut T,
    capacity: u32,
    needed: *mut u32,
) -> Api<()> {
    let (files, ctx) = if input.is_null() {
        let files = files(h)?;
        let section = T::input(section).ok_or(ERROR_INVALID_PARAMETER)?;
        let ctx = select(&files, &section, T::input(key).as_deref(), 0, None)?;
        (files, ctx)
    } else {
        context(input)?
    };
    let (file, line) = resolve(&files, ctx)?;
    fields_text(file, &line.values, false, out, capacity, needed)
}
pub unsafe extern "win64" fn SetupGetLineTextA(
    input: *const u8,
    h: HANDLE,
    section: LPCSTR,
    key: LPCSTR,
    out: LPSTR,
    capacity: u32,
    needed: *mut u32,
) -> BOOL {
    result(line_text(input, h, section, key, out, capacity, needed))
}
pub unsafe extern "win64" fn SetupGetLineTextW(
    input: *const u8,
    h: HANDLE,
    section: LPCWSTR,
    key: LPCWSTR,
    out: LPWSTR,
    capacity: u32,
    needed: *mut u32,
) -> BOOL {
    result(line_text(input, h, section, key, out, capacity, needed))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::{from_ansi, from_wide, to_wide_z};
    use std::ptr::{null, null_mut};

    struct TestInf(HANDLE);
    impl Drop for TestInf {
        fn drop(&mut self) {
            SetupCloseInfFile(self.0);
        }
    }
    fn fixture(text: &str) -> TestInf {
        let file = Arc::new(
            InfFile::parse("P:\\Inf\\fixture.inf".into(), text.as_bytes(), None, 2).unwrap(),
        );
        let id = file.id;
        table().lock().unwrap().insert(id, vec![file]);
        TestInf(id as HANDLE)
    }

    #[test]
    fn field_sizes_multisz_and_raw_fields_respect_unaligned_context_and_guest_buffers() {
        assert_eq!(std::mem::size_of::<Context>(), 24);
        let h = fixture(
            "[Version]\nsignature=$Chicago$\n[Data]\nKey=%foo%,B,,unused\n[Strings]\nfoo=\"café\"",
        );
        let mut bytes = [0xccu8; 96];
        unsafe {
            let ctx = bytes.as_mut_ptr().add(1);
            let needed = bytes.as_mut_ptr().add(25).cast::<u32>();
            let out = bytes.as_mut_ptr().add(29).cast::<u16>();
            assert_eq!(
                SetupFindFirstLineA(h.0, b"data\0".as_ptr(), b"KEY\0".as_ptr(), ctx),
                1
            );
            assert_eq!(SetupGetFieldCount(ctx), 4);
            assert_eq!(from_wide(pSetupGetField(ctx, 1)), "%foo%");
            assert_eq!(SetupGetStringFieldW(ctx, 1, null_mut(), 0, needed), 1);
            assert_eq!(needed.read_unaligned(), 5);
            assert_eq!(SetupGetStringFieldW(ctx, 1, out, 4, needed), 0);
            assert_eq!(crate::teb::last_error(), ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(out.read_unaligned(), 0xcccc);
            assert_eq!(SetupGetStringFieldW(ctx, 1, out, 5, needed), 1);
            assert_eq!(from_wide(out), "café");
            assert_eq!(SetupGetStringFieldA(ctx, 1, null_mut(), 0, needed), 1);
            assert_eq!(needed.read_unaligned(), 6);
            assert_eq!(SetupGetMultiSzFieldW(ctx, 1, out, 8, needed), 1);
            assert_eq!(needed.read_unaligned(), 8);
            assert_eq!(from_wide(out.add(5)), "B");
            assert_eq!(out.add(7).read_unaligned(), 0);
            assert_eq!(bytes[45], 0xcc);
            assert_eq!(
                SetupGetLineTextA(ctx, null_mut(), null(), null(), out.cast(), 32, needed),
                1
            );
            assert_eq!(from_ansi(out.cast()), "café,B,,unused");
            assert_eq!(SetupGetStringFieldW(ctx, 5, out, 32, needed), 0);
            assert_eq!(crate::teb::last_error(), 0);
            drop(h);
            assert_eq!(SetupGetFieldCount(ctx), 0);
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_HANDLE);
        }
    }

    #[test]
    fn expanded_line_sizes_are_independent_of_the_advertised_buffer_capacity() {
        let value = "b".repeat(511);
        let source = format!(
            "[Version]\nSignature=$Chicago$\n[Data]\nkey={},%more%\n[Strings]\nmore={value}",
            "%more%".repeat(8)
        );
        let h = fixture(&source);
        let mut ctx = [0u8; 24];
        let mut size = 0;
        let mut buf = vec![0xccu8; 9 * 511 + 3];
        unsafe {
            assert_eq!(
                SetupGetLineByIndexA(h.0, b"Data\0".as_ptr(), 0, ctx.as_mut_ptr()),
                1
            );
            let read = |out, cap, required| {
                SetupGetLineTextA(ctx.as_ptr(), null_mut(), null(), null(), out, cap, required)
            };
            assert_eq!(read(null_mut(), 0, &mut size), 1);
            assert_eq!(size, 9 * 511 + 2);
            assert_eq!(read(buf.as_mut_ptr(), size - 1, &mut size), 0);
            assert_eq!(crate::teb::last_error(), ERROR_INSUFFICIENT_BUFFER);
            assert!(buf.iter().all(|&b| b == 0xcc));
            assert_eq!(read(buf.as_mut_ptr(), u32::MAX, &mut size), 1);
            assert_eq!(buf[8 * 511], b',');
            assert_eq!(&buf[size as usize - 1..], &[0, 0xcc]);
        }
    }

    #[test]
    fn numeric_and_binary_fields_validate_before_modifying_outputs() {
        let h=fixture("[Version]\nSignature=$Windows NT$\n[bytes]\na=0,11,022,0xaA,0x0Ff\nb=123\nc=-0x10,077,,08");
        let mut ctx = [0u8; 24];
        let ctx = ctx.as_mut_ptr();
        let mut buf = [0xccu8; 6];
        let mut size = 777;
        let mut n = 0;
        unsafe {
            assert_eq!(SetupGetLineByIndexA(h.0, b"bytes\0".as_ptr(), 0, ctx), 1);
            assert_eq!(
                SetupGetBinaryField(ctx, 2, buf.as_mut_ptr(), 3, &mut size),
                0
            );
            assert_eq!((size, buf), (4, [0xcc; 6]));
            assert_eq!(
                SetupGetBinaryField(ctx, 1, buf.as_mut_ptr(), 5, &mut size),
                1
            );
            assert_eq!(buf, [0, 17, 34, 170, 255, 0xcc]);
            assert_eq!(SetupFindNextLine(ctx, ctx), 1);
            assert_eq!(
                SetupGetBinaryField(ctx, 1, buf.as_mut_ptr(), 0, &mut size),
                0
            );
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_DATA);
            assert_eq!((size, buf[0]), (5, 0));
            assert_eq!(SetupFindNextLine(ctx, ctx), 1);
            for (idx, expected) in [(1, -16), (2, 63), (3, 0)] {
                assert_eq!(SetupGetIntField(ctx, idx, &mut n), 1);
                assert_eq!(n, expected);
            }
            assert_eq!(SetupGetIntField(ctx, 4, &mut n), 0);
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_DATA);
            assert_eq!(SetupFindNextLine(ctx, ctx), 0);
            assert_eq!(crate::teb::last_error(), LINE_NOT_FOUND);
        }
    }

    #[test]
    fn opened_utf16_and_appended_guest_inf_files_share_line_traversal() {
        let dir = std::env::temp_dir().join(format!("pf-read-inf-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test(r"S:\InfTest", &dir);
        let first="\u{feff}[Version]\nSignature=$Chicago$\nLayoutFile=S:\\InfTest\\second.inf\n[Data]\nKey=first";
        let bytes: Vec<u8> = first.encode_utf16().flat_map(u16::to_le_bytes).collect();
        std::fs::write(dir.join("first.inf"), bytes).unwrap();
        std::fs::write(
            dir.join("second.inf"),
            "[Version]\nSignature=$Chicago$\n[data]\nother=x\nKey=last",
        )
        .unwrap();
        std::fs::write(
            dir.join("bad.inf"),
            "[Version]\nSignature=$Chicago$\n[unfinished",
        )
        .unwrap();
        let mut ctx = [0u8; 24];
        let ctx = ctx.as_mut_ptr();
        let mut error_line = 99;
        unsafe {
            assert_eq!(
                SetupOpenInfFileA(
                    b"S:\\InfTest\\bad.inf\0".as_ptr(),
                    null(),
                    2,
                    &mut error_line
                ),
                INVALID_HANDLE_VALUE
            );
            assert_eq!(error_line, 3);
            let h = TestInf(SetupOpenInfFileW(
                to_wide_z(r"S:\InfTest\first.inf").as_ptr(),
                null(),
                2,
                &mut error_line,
            ));
            assert_ne!(h.0, INVALID_HANDLE_VALUE);
            assert_eq!(error_line, 0);
            assert_eq!(
                SetupFindFirstLineA(h.0, b"Data\0".as_ptr(), b"key\0".as_ptr(), ctx),
                1
            );
            let raw = pSetupGetField(ctx, 1);
            assert_eq!(SetupOpenAppendInfFileA(null(), h.0, &mut error_line), 1);
            assert_eq!(SetupGetLineCountA(h.0, b"Data\0".as_ptr()), 3);
            assert_eq!(
                SetupFindNextMatchLineW(ctx, to_wide_z("key").as_ptr(), ctx),
                1
            );
            assert_eq!(from_wide(pSetupGetField(ctx, 1)), "last");
            assert_eq!(from_wide(raw), "first");
            assert_eq!(SetupFindNextLine(ctx, ctx), 0);
            assert_eq!(SetupGetLineByIndexA(h.0, b"Data\0".as_ptr(), 1, ctx), 1);
            assert_eq!(from_wide(pSetupGetField(ctx, 0)), "other");
            assert_eq!(SetupGetLineCountA(h.0, b"missing\0".as_ptr()), -1);
            assert_eq!(crate::teb::last_error(), SECTION_NOT_FOUND);

            // Fill the handle with references to the same immutable child.
            // This models repeated LayoutFile entries without 254 more opens.
            {
                let mut handles = table().lock().unwrap();
                let list = handles.get_mut(&(h.0 as usize)).unwrap();
                let repeated = Arc::clone(&list[1]);
                list.resize(256, repeated);
            }
            assert_eq!(SetupOpenAppendInfFileW(null(), h.0, &mut error_line), 0);
            assert_eq!(crate::teb::last_error(), ERROR_NOT_ENOUGH_MEMORY);
            assert_eq!(files(h.0).unwrap().len(), 256);
            assert_eq!(from_wide(raw), "first");
        }
        for name in ["first.inf", "second.inf", "bad.inf"] {
            std::fs::remove_file(dir.join(name)).unwrap();
        }
        std::fs::remove_dir(dir).unwrap();
    }
    #[test]
    fn metadata_snapshot_remains_queryable_after_close_and_preserves_appended_file_order() {
        let h=fixture("[Version]\nSignature=$Chicago$\nProvider=%vendor%\nCatalogFile=basic.cat\nCatalogFile.NTamd64=guest.cat\n[Strings]\nvendor=Example");
        let second = InfFile::parse(
            r"Q:\More\second.inf".into(),
            b"[Version]\nSignature=$Windows NT$\nDriverVer=01/02/2003,1.2.3.4",
            None,
            2,
        )
        .unwrap();
        table()
            .lock()
            .unwrap()
            .get_mut(&(h.0 as usize))
            .unwrap()
            .push(Arc::new(second));
        unsafe {
            let mut bytes = 0;
            assert_eq!(
                SetupGetInfInformationA(h.0, 1, null_mut(), 0, &mut bytes),
                1
            );
            assert!(bytes > 16);
            let mut buffer = vec![0xccu8; bytes as usize + 2];
            let info = buffer.as_mut_ptr().add(1);
            assert_eq!(
                SetupGetInfInformationW(h.0, 1, info, bytes - 1, &mut bytes),
                0
            );
            assert_eq!(crate::teb::last_error(), ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(info.read(), 0xcc);
            assert_eq!(SetupGetInfInformationW(h.0, 1, info, bytes, &mut bytes), 1);
            drop(h);
            assert_eq!(
                (
                    info.cast::<u32>().read_unaligned(),
                    info.add(4).cast::<u32>().read_unaligned()
                ),
                (2, 2)
            );
            assert_eq!(buffer[bytes as usize + 1], 0xcc);
            let mut out = [0u8; 128];
            let out = out.as_mut_ptr();
            let mut needed = 0;
            assert_eq!(
                SetupQueryInfFileInformationA(info, 1, out, 128, &mut needed),
                1
            );
            assert_eq!(from_ansi(out), r"Q:\More\second.inf");
            assert_eq!(
                SetupQueryInfFileInformationA(info, 2, out, 128, &mut needed),
                0
            );
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(
                SetupQueryInfVersionInformationA(
                    info,
                    1,
                    b"DriverVer\0".as_ptr(),
                    out,
                    128,
                    &mut needed
                ),
                1
            );
            assert_eq!(from_ansi(out), "01/02/2003,1.2.3.4");
            assert_eq!(
                SetupQueryInfVersionInformationW(
                    info,
                    0,
                    to_wide_z("Provider").as_ptr(),
                    out.cast(),
                    64,
                    &mut needed
                ),
                1
            );
            assert_eq!(from_wide(out.cast()), "Example");
            let mut original = [0xccu8; 526];
            let original = original.as_mut_ptr().add(1);
            original.cast::<u32>().write_unaligned(524);
            assert_eq!(
                SetupQueryInfOriginalFileInformationA(info, 0, null(), original),
                1
            );
            assert_eq!(from_ansi(original.add(4)), "fixture.inf");
            assert_eq!(from_ansi(original.add(264)), "guest.cat");
            assert_eq!(
                SetupQueryInfFileInformationA(1usize as *const u8, 0, out, 128, &mut needed),
                0
            );
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_DATA);
            info.add(8).cast::<u32>().write_unaligned(u32::MAX);
            assert_eq!(
                SetupQueryInfFileInformationA(info, 0, out, 128, &mut needed),
                0
            );
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_DATA);
        }
    }

    #[test]
    fn install_section_prefers_guest_architecture_and_checks_alternate_platform() {
        let h = fixture(
            "[Version]\nSignature=$Chicago$\n[Add.NT]\n[Add.NTamd64]\n[Add.NTarm64]\n[plain]",
        );
        let mut buffer = [0u8; 64];
        let out = buffer.as_mut_ptr();
        let mut extension = null_mut();
        let mut needed = 0;
        unsafe {
            assert_eq!(
                SetupDiGetActualSectionToInstallA(
                    h.0,
                    b"Add\0".as_ptr(),
                    out,
                    64,
                    &mut needed,
                    &mut extension
                ),
                1
            );
            assert_eq!(from_ansi(out), "Add.NTamd64");
            assert_eq!(needed, 12);
            assert_eq!(extension, out.add(3));
            assert_eq!(from_ansi(extension), ".NTamd64");
            let mut platform = [0u8; 29];
            let p = platform.as_mut_ptr().add(1);
            p.cast::<u32>().write_unaligned(28);
            p.add(4).cast::<u32>().write_unaligned(2);
            p.add(16).cast::<u16>().write_unaligned(12);
            assert_eq!(
                SetupDiGetActualSectionToInstallExA(
                    h.0,
                    b"Add\0".as_ptr(),
                    p,
                    out,
                    64,
                    &mut needed,
                    &mut extension,
                    null_mut()
                ),
                1
            );
            assert_eq!(from_ansi(out), "Add.NTarm64");
            p.add(16).cast::<u16>().write_unaligned(0);
            assert_eq!(
                SetupDiGetActualSectionToInstallExA(
                    h.0,
                    b"Add\0".as_ptr(),
                    p,
                    out,
                    64,
                    &mut needed,
                    &mut extension,
                    null_mut()
                ),
                1
            );
            assert_eq!(from_ansi(out), "Add.NT");
            assert_eq!(
                SetupDiGetActualSectionToInstallA(
                    h.0,
                    b"plain\0".as_ptr(),
                    out,
                    64,
                    &mut needed,
                    &mut extension
                ),
                1
            );
            assert_eq!(from_ansi(out), "plain");
            assert!(extension.is_null());
            p.cast::<u32>().write_unaligned(8);
            assert_eq!(
                SetupDiGetActualSectionToInstallExA(
                    h.0,
                    b"Add\0".as_ptr(),
                    p,
                    out,
                    64,
                    &mut needed,
                    &mut extension,
                    null_mut()
                ),
                0
            );
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);
        }
    }

    #[test]
    fn source_disk_metadata_rounds_each_file_and_destination_ids_are_handle_local() {
        let text="[Version]\nSignature=$Windows NT$\n[Copy]\none.dll\nrenamed.dll,two.dll\n[SourceDisksFiles]\none.dll=1,other,32\ntwo.dll=1,,257\nhuge=1,,4294967295\n[SourceDisksFiles.amd64]\none.dll=2,guest,255\n[SourceDisksNames]\n2=%disk%,disk.cab,,amd64\n[DestinationDirs]\nCopy=32769,bin\nDefaultDestDir=11,shared\n[Strings]\ndisk=Install Disc";
        let h = fixture(text);
        let another = fixture(text);
        let mut ctx = [0u8; 24];
        let ctx = ctx.as_mut_ptr();
        let mut data = [0u8; 96];
        let out = data.as_mut_ptr();
        let mut needed = 0;
        let mut id = 0;
        unsafe {
            assert_eq!(SetupFindFirstLineA(h.0, b"copy\0".as_ptr(), null(), ctx), 1);
            assert_eq!(
                SetupGetSourceFileLocationA(
                    h.0,
                    ctx,
                    b"two.dll\0".as_ptr(),
                    &mut id,
                    out,
                    96,
                    &mut needed
                ),
                1
            );
            assert_eq!((id, needed), (2, 6));
            assert_eq!(from_ansi(out), "guest");
            assert_eq!(SetupGetSourceInfoA(h.0, id, 3, out, 96, &mut needed), 1);
            assert_eq!(from_ansi(out), "Install Disc");
            let mut size = 0;
            assert_eq!(
                SetupGetSourceFileSizeA(h.0, null(), null(), b"Copy\0".as_ptr(), &mut size, 256),
                1
            );
            assert_eq!(size, 768);
            assert_eq!(
                SetupGetSourceFileSizeA(h.0, null(), b"huge\0".as_ptr(), null(), &mut size, 2),
                0
            );
            assert_eq!((size, crate::teb::last_error()), (768, 534));
            assert_eq!(
                SetupSetDirectoryIdA(h.0, 32769, b"Q:\\Target\0".as_ptr()),
                1
            );
            assert_eq!(
                SetupGetTargetPathA(h.0, ctx, null(), out, 96, &mut needed),
                1
            );
            assert_eq!(from_ansi(out), r"Q:\Target\bin");
            assert_eq!(
                SetupGetTargetPathA(another.0, null(), b"Copy\0".as_ptr(), out, 96, &mut needed),
                0
            );
            assert_eq!(
                SetupGetTargetPathA(h.0, null(), null(), out, 96, &mut needed),
                1
            );
            assert_eq!(from_ansi(out), format!(r"{}\shared", SYSTEM_DIR));
            assert_eq!(SetupSetDirectoryIdA(h.0, 32769, null()), 1);
            assert_eq!(
                SetupGetTargetPathA(h.0, ctx, null(), out, 96, &mut needed),
                0
            );
        }
    }

    #[test]
    fn guest_directory_filter_and_class_use_the_inf_signature_and_version() {
        let dir = std::env::temp_dir().join(format!("pf-inf-query-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test(r"S:\InfQuery", &dir);
        let version = format!(
            "[Version]\nSignature=$Chicago$\nClass=Display\nClassGUID={DISPLAY_CLASS_GUID_STR}"
        );
        std::fs::write(dir.join("device.inf"), &version).unwrap();
        std::fs::write(dir.join("other.INF"), "[Identification]\nOptionType=Test").unwrap();
        std::fs::write(dir.join("ignore.txt"), &version).unwrap();
        let mut data = [0xccu8; 96];
        let mut needed = 0;
        unsafe {
            let out = data.as_mut_ptr();
            assert_eq!(
                SetupGetInfFileListA(b"S:\\InfQuery\0".as_ptr(), 2, out, 96, &mut needed),
                1
            );
            assert_eq!(from_ansi(out), "device.inf");
            assert_eq!(needed, 12);
            assert_eq!(data[11], 0);
            assert_eq!(
                SetupGetInfFileListA(b"S:\\InfQuery\0".as_ptr(), 3, out, 96, &mut needed),
                1
            );
            assert_eq!(from_ansi(out.add(11)), "other.INF");
            let mut bytes = [0xccu8; 18];
            let guid = bytes.as_mut_ptr().add(1);
            let name = to_wide_z(r"S:\InfQuery\device.inf");
            assert_eq!(
                SetupDiGetINFClassW(name.as_ptr(), guid, out.cast(), 48, &mut needed),
                1
            );
            assert_eq!(from_wide(out.cast()), "Display");
            assert_eq!(&bytes[1..17], &GUID_DEVCLASS_DISPLAY);
            assert_eq!((bytes[0], bytes[17], needed), (0xcc, 0xcc, 8));
            assert_eq!(
                SetupOpenInfFileW(name.as_ptr(), to_wide_z("HIDClass").as_ptr(), 2, null_mut()),
                INVALID_HANDLE_VALUE
            );
            assert_eq!(crate::teb::last_error(), 0xe000_0201);
        }
        for name in ["device.inf", "other.INF", "ignore.txt"] {
            std::fs::remove_file(dir.join(name)).unwrap();
        }
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn setup_get_inf_sections_returns_deduplicated_multi_sz_with_unaligned_outputs() {
        let _mount = crate::path::tests::temp_mount(r"C:\InfSecTest");
        let base_path = crate::path::to_host(r"C:\InfSecTest\base.inf").unwrap();
        let extra_path = crate::path::to_host(r"C:\InfSecTest\extra.inf").unwrap();
        std::fs::write(
            &base_path,
            "[Version]\r\nSignature=\"$Windows NT$\"\r\n[Alpha]\r\nk=1\r\n",
        )
        .unwrap();
        std::fs::write(
            &extra_path,
            "[Version]\r\nSignature=\"$Windows NT$\"\r\n[Beta]\r\nk=2\r\n",
        )
        .unwrap();
        unsafe {
            let h = SetupOpenInfFileW(
                to_wide_z(r"C:\InfSecTest\base.inf").as_ptr(),
                null(),
                2,
                null_mut(),
            );
            assert_ne!(h, INVALID_HANDLE_VALUE);
            assert_eq!(
                SetupOpenAppendInfFileW(to_wide_z(r"C:\InfSecTest\extra.inf").as_ptr(), h, null_mut()),
                TRUE
            );

            // Probe size with unaligned size_needed pointer.
            let mut need_raw = [0xAAu8; 6];
            let need_ptr = need_raw.as_mut_ptr().add(1).cast::<u32>();
            assert_eq!(SetupGetInfSections(h, null_mut(), 0, need_ptr), TRUE);
            let need = need_ptr.read_unaligned();
            // "Version\0Alpha\0Beta\0\0" = 8 + 6 + 5 + 1 = 20 WCHARs.
            assert_eq!(need, 20);
            assert_eq!((need_raw[0], need_raw[5]), (0xAA, 0xAA));

            // Null buffer with nonzero capacity fails with ERROR_INVALID_USER_BUFFER.
            assert_eq!(SetupGetInfSections(h, null_mut(), 4, need_ptr), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_USER_BUFFER);

            // Too-small buffer reports required size and ERROR_INSUFFICIENT_BUFFER.
            let mut small = [0u16; 8];
            assert_eq!(SetupGetInfSections(h, small.as_mut_ptr(), 8, need_ptr), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(need_ptr.read_unaligned(), 20);

            // Exact unaligned wide buffer receives double-NUL section list.
            let mut buf_raw = [0xCCu8; 42];
            let out = buf_raw.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(SetupGetInfSections(h, out, need, need_ptr), TRUE);
            assert_eq!((buf_raw[0], buf_raw[41]), (0xCC, 0xCC));
            let mut words = Vec::with_capacity(need as usize);
            for i in 0..need as usize {
                words.push(out.add(i).read_unaligned());
            }
            let sections: Vec<String> = words[..words.len() - 1]
                .split(|&u| u == 0)
                .filter(|s| !s.is_empty())
                .map(String::from_utf16_lossy)
                .collect();
            assert_eq!(sections, vec!["Version", "Alpha", "Beta"]);
            assert_eq!(words[words.len() - 1], 0);

            SetupCloseInfFile(h);
            assert_eq!(SetupGetInfSections(h, null_mut(), 0, need_ptr), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_HANDLE);
        }
    }
}
