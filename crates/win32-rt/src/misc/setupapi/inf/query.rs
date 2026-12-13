//! Read-only INF source and destination queries. Adapted from Wine 12.0-rc2
//! dlls/setupapi/query.c (Copyright 2006 James Hawkins), dirid.c and install.c
//! (Copyright 2002 Alexandre Julliard for CodeWeavers), devinst.c (Copyright
//! 2000 Andreas Mohr for CodeWeavers). LGPL-2.1-or-later.
use super::*;

unsafe fn set_directory<T: Unit>(h: HANDLE, id: u32, dir: *const T) -> Api<()> {
    let files = files(h)?;
    if id != 0 && id < 0x8000 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let value = if id == 0 { None } else { T::input(dir) };
    let mut map = files[0].user_dirs.lock().unwrap();
    if id == 0 {
        map.clear();
    } else if let Some(dir) = value {
        map.insert(id, dir);
    } else {
        map.remove(&id);
    }
    Ok(())
}
pub unsafe extern "win64" fn SetupSetDirectoryIdA(h: HANDLE, id: u32, dir: LPCSTR) -> BOOL {
    result(set_directory(h, id, dir))
}
pub unsafe extern "win64" fn SetupSetDirectoryIdW(h: HANDLE, id: u32, dir: LPCWSTR) -> BOOL {
    result(set_directory(h, id, dir))
}

unsafe fn target_path<T: Unit>(
    h: HANDLE,
    input: *const u8,
    section: *const T,
    out: *mut T,
    capacity: u32,
    needed: *mut u32,
) -> Api<()> {
    let snapshot = files(h)?;
    let section = if input.is_null() {
        T::input(section)
    } else {
        let (source, ctx) = context(input)?;
        let (file, _) = resolve(&source, ctx)?;
        Some(file.sections[ctx.section as usize].name.clone())
    };
    let lookup = |key: &str| select(&snapshot, "DestinationDirs", Some(key), 0, None).ok();
    let entry = section
        .as_deref()
        .and_then(lookup)
        .or_else(|| lookup("DefaultDestDir"));
    let Some(ctx) = entry else {
        return emit_string(SYSTEM_DIR, out, capacity, needed);
    };
    let (file, line) = resolve(&snapshot, ctx)?;
    let id = parse_integer(&field(file, line, 1)?)? as u32;
    let mut path = file.directory(id).ok_or(ERROR_INVALID_DATA)?;
    let relative = field(file, line, 2).unwrap_or_default();
    if !relative.is_empty() {
        if !path.is_empty() && !path.ends_with('\\') {
            path.push('\\');
        }
        path.push_str(if path.is_empty() {
            &relative
        } else {
            relative.trim_start_matches('\\')
        });
    }
    if path.len() > 3 {
        path.truncate(path.trim_end_matches('\\').len());
    }
    emit_string(&path, out, capacity, needed)
}

pub unsafe extern "win64" fn SetupGetTargetPathA(
    h: HANDLE,
    ctx: *const u8,
    section: LPCSTR,
    out: LPSTR,
    cap: u32,
    needed: *mut u32,
) -> BOOL {
    result(target_path(h, ctx, section, out, cap, needed))
}
pub unsafe extern "win64" fn SetupGetTargetPathW(
    h: HANDLE,
    ctx: *const u8,
    section: LPCWSTR,
    out: LPWSTR,
    cap: u32,
    needed: *mut u32,
) -> BOOL {
    result(target_path(h, ctx, section, out, cap, needed))
}

fn field(file: &InfFile, line: &Line, index: u32) -> Api<String> {
    let field = line.field(index).ok_or(ERROR_INVALID_DATA)?;
    Ok(file.expand(&field.text))
}

// These platform qualifiers describe the guest. Compiling the runtime for
// Apple Silicon must not make SourceDisksFiles.arm64 take precedence.
fn disk_entry<'a>(
    files: &'a [Arc<InfFile>],
    section: &str,
    key: &str,
) -> Api<(&'a InfFile, &'a Line)> {
    let ctx = select(files, &format!("{section}.amd64"), Some(key), 0, None)
        .or_else(|_| select(files, section, Some(key), 0, None))?;
    resolve(files, ctx)
}

unsafe fn source_location<T: Unit>(
    h: HANDLE,
    input: *const u8,
    name: *const T,
    id: *mut u32,
    out: *mut T,
    cap: u32,
    needed: *mut u32,
) -> Api<()> {
    if id.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    // As in Wine and Windows, a supplied context takes precedence and looks
    // up its first field (the destination name) even when field 2 differs.
    let key = if input.is_null() {
        T::input(name).ok_or(ERROR_INVALID_PARAMETER)?
    } else {
        get_string(input, 1)?
    };
    let snapshot = files(h)?;
    let (file, line) = disk_entry(&snapshot, "SourceDisksFiles", &key)?;
    let disk = parse_integer(&field(file, line, 1)?)?;
    id.write_unaligned(disk as u32);
    emit_string(&field(file, line, 2).unwrap_or_default(), out, cap, needed)
}
pub unsafe extern "win64" fn SetupGetSourceFileLocationA(
    h: HANDLE,
    ctx: *const u8,
    name: LPCSTR,
    id: *mut u32,
    out: LPSTR,
    cap: u32,
    needed: *mut u32,
) -> BOOL {
    result(source_location(h, ctx, name, id, out, cap, needed))
}
pub unsafe extern "win64" fn SetupGetSourceFileLocationW(
    h: HANDLE,
    ctx: *const u8,
    name: LPCWSTR,
    id: *mut u32,
    out: LPWSTR,
    cap: u32,
    needed: *mut u32,
) -> BOOL {
    result(source_location(h, ctx, name, id, out, cap, needed))
}
unsafe fn source_info<T: Unit>(
    h: HANDLE,
    id: u32,
    info: u32,
    out: *mut T,
    cap: u32,
    needed: *mut u32,
) -> Api<()> {
    let snapshot = files(h)?;
    let (file, line) = disk_entry(&snapshot, "SourceDisksNames", &id.to_string())?;
    let index = match info {
        1 => 4, // SRCINFO_PATH
        2 => 2, // SRCINFO_TAGFILE
        3 => 1, // SRCINFO_DESCRIPTION
        4 => 5, // SRCINFO_FLAGS
        5 => 6, // SRCINFO_TAGFILE2
        _ => return Err(ERROR_INVALID_PARAMETER),
    };
    emit_string(
        &field(file, line, index).unwrap_or_default(),
        out,
        cap,
        needed,
    )
}
pub unsafe extern "win64" fn SetupGetSourceInfoA(
    h: HANDLE,
    id: u32,
    info: u32,
    out: LPSTR,
    cap: u32,
    needed: *mut u32,
) -> BOOL {
    result(source_info(h, id, info, out, cap, needed))
}
pub unsafe extern "win64" fn SetupGetSourceInfoW(
    h: HANDLE,
    id: u32,
    info: u32,
    out: LPWSTR,
    cap: u32,
    needed: *mut u32,
) -> BOOL {
    result(source_info(h, id, info, out, cap, needed))
}

// SourceDisksFiles records disk ID, relative directory and uncompressed byte
// count. Without that last field the INF cannot establish a size.
fn source_bytes(files: &[Arc<InfFile>], name: &str, round: u32) -> Api<u32> {
    let (f, line) = disk_entry(files, "SourceDisksFiles", name)?;
    let value = field(f, line, 3)?;
    let bytes = if let Some(hex) = value
        .strip_prefix("0x")
        .or_else(|| value.strip_prefix("0X"))
    {
        u32::from_str_radix(hex, 16)
    } else {
        value.parse::<u32>()
    }
    .map_err(|_| ERROR_INVALID_DATA)?;
    let quantum = round.max(1);
    bytes.div_ceil(quantum).checked_mul(quantum).ok_or(534)
}
fn copy_source(file: &InfFile, line: &Line) -> Api<String> {
    match field(file, line, 2) {
        Ok(name) if !name.is_empty() => Ok(name),
        _ => field(file, line, 1),
    }
}
unsafe fn source_size<T: Unit>(
    h: HANDLE,
    input: *const u8,
    name: *const T,
    section: *const T,
    out: *mut u32,
    round: u32,
) -> Api<()> {
    if out.is_null()
        || (!input.is_null() as u8 + !name.is_null() as u8 + !section.is_null() as u8) != 1
    {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let snapshot = files(h)?;
    let size = if let Some(name) = T::input(name) {
        source_bytes(&snapshot, &name, round)?
    } else if let Some(section) = T::input(section) {
        let mut found = false;
        let mut total = 0u32;
        for file in &snapshot {
            let Some(index) = file.section_index(&section) else {
                continue;
            };
            found = true;
            for line in &file.sections[index].lines {
                let bytes = source_bytes(&snapshot, &copy_source(file, line)?, round)?;
                total = total.checked_add(bytes).ok_or(534u32)?;
            }
        }
        if !found {
            return Err(SECTION_NOT_FOUND);
        }
        total
    } else {
        let (source, ctx) = context(input)?;
        let (file, line) = resolve(&source, ctx)?;
        source_bytes(&snapshot, &copy_source(file, line)?, round)?
    };
    out.write_unaligned(size);
    Ok(())
}
pub unsafe extern "win64" fn SetupGetSourceFileSizeA(
    h: HANDLE,
    ctx: *const u8,
    name: LPCSTR,
    section: LPCSTR,
    out: *mut u32,
    round: u32,
) -> BOOL {
    result(source_size(h, ctx, name, section, out, round))
}
pub unsafe extern "win64" fn SetupGetSourceFileSizeW(
    h: HANDLE,
    ctx: *const u8,
    name: LPCWSTR,
    section: LPCWSTR,
    out: *mut u32,
    round: u32,
) -> BOOL {
    result(source_size(h, ctx, name, section, out, round))
}

pub(super) unsafe fn suffix(platform: *const u8) -> Api<&'static str> {
    if platform.is_null() {
        return Ok(".NTamd64");
    }
    if !matches!(platform.cast::<u32>().read_unaligned(), 20 | 28) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    match platform.add(4).cast::<u32>().read_unaligned() {
        1 => Ok(".Win"),
        2 => match platform.add(16).cast::<u16>().read_unaligned() {
            0 => Ok(".NTx86"),
            5 => Ok(".NTarm"),
            6 => Ok(".NTia64"),
            9 => Ok(".NTamd64"),
            12 => Ok(".NTarm64"),
            _ => Err(ERROR_INVALID_PARAMETER),
        },
        _ => Err(ERROR_INVALID_PARAMETER),
    }
}

unsafe fn actual<T: Unit>(
    h: HANDLE,
    section: *const T,
    platform: *const u8,
    out: *mut T,
    cap: u32,
    needed: *mut u32,
    extension: *mut *mut T,
    reserved: *mut c_void,
) -> Api<()> {
    if !reserved.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let base = T::input(section).ok_or(ERROR_INVALID_PARAMETER)?;
    let snapshot = files(h)?;
    let suffix = suffix(platform)?;
    let exists = |name: &str| snapshot.iter().any(|f| f.section_index(name).is_some());
    let mut full = format!("{base}{suffix}");
    if !exists(&full) {
        full = format!("{base}.NT");
        if suffix == ".Win" || !exists(&full) {
            full = base.clone();
        }
    }
    emit_string(&full, out, cap, needed)?;
    if !extension.is_null() && !out.is_null() {
        let ext = if full == base {
            std::ptr::null_mut()
        } else {
            out.add(T::encode(&base).len())
        };
        extension.write_unaligned(ext);
    }
    Ok(())
}
pub unsafe extern "win64" fn SetupDiGetActualSectionToInstallExA(
    h: HANDLE,
    section: LPCSTR,
    platform: *const u8,
    out: LPSTR,
    cap: u32,
    needed: *mut u32,
    extension: *mut LPSTR,
    reserved: *mut c_void,
) -> BOOL {
    result(actual(
        h, section, platform, out, cap, needed, extension, reserved,
    ))
}
pub unsafe extern "win64" fn SetupDiGetActualSectionToInstallExW(
    h: HANDLE,
    section: LPCWSTR,
    platform: *const u8,
    out: LPWSTR,
    cap: u32,
    needed: *mut u32,
    extension: *mut LPWSTR,
    reserved: *mut c_void,
) -> BOOL {
    result(actual(
        h, section, platform, out, cap, needed, extension, reserved,
    ))
}
pub unsafe extern "win64" fn SetupDiGetActualSectionToInstallA(
    h: HANDLE,
    section: LPCSTR,
    out: LPSTR,
    cap: u32,
    needed: *mut u32,
    extension: *mut LPSTR,
) -> BOOL {
    result(actual(
        h,
        section,
        std::ptr::null(),
        out,
        cap,
        needed,
        extension,
        std::ptr::null_mut(),
    ))
}
pub unsafe extern "win64" fn SetupDiGetActualSectionToInstallW(
    h: HANDLE,
    section: LPCWSTR,
    out: LPWSTR,
    cap: u32,
    needed: *mut u32,
    extension: *mut LPWSTR,
) -> BOOL {
    result(actual(
        h,
        section,
        std::ptr::null(),
        out,
        cap,
        needed,
        extension,
        std::ptr::null_mut(),
    ))
}

unsafe fn inf_class<T: Unit>(
    name: *const T,
    guid: *mut u8,
    out: *mut T,
    cap: u32,
    needed: *mut u32,
) -> Api<()> {
    let name = T::input(name).ok_or(ERROR_INVALID_PARAMETER)?;
    let file = load(&name, None, 2, std::ptr::null_mut())?;
    if guid.is_null() || out.is_null() || cap == 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let class = file.value("version", "Class");
    let identifier = file.value("version", "ClassGUID");
    let bytes = match identifier {
        Some(text) => {
            Some(crate::misc::ole32::parse_guid_str(&text).ok_or(ERROR_INVALID_PARAMETER)?)
        }
        None => match class.as_deref() {
            Some(s) if s.eq_ignore_ascii_case("Display") => Some(GUID_DEVCLASS_DISPLAY),
            Some(s) if s.eq_ignore_ascii_case("HIDClass") => Some(GUID_HIDCLASS),
            None => return Err(0xe000_0200), // ERROR_NO_ASSOCIATED_CLASS
            _ => None,
        },
    };
    let name = class.unwrap_or_else(|| match bytes {
        Some(GUID_DEVCLASS_DISPLAY) => "Display".into(),
        Some(GUID_HIDCLASS) => "HIDClass".into(),
        _ => String::new(),
    });
    emit_string(&name, out, cap, needed)?;
    if let Some(bytes) = bytes {
        guid.cast::<[u8; 16]>().write_unaligned(bytes);
    }
    Ok(())
}
pub unsafe extern "win64" fn SetupDiGetINFClassA(
    name: LPCSTR,
    guid: *mut u8,
    out: LPSTR,
    cap: u32,
    needed: *mut u32,
) -> BOOL {
    result(inf_class(name, guid, out, cap, needed))
}
pub unsafe extern "win64" fn SetupDiGetINFClassW(
    name: LPCWSTR,
    guid: *mut u8,
    out: LPWSTR,
    cap: u32,
    needed: *mut u32,
) -> BOOL {
    result(inf_class(name, guid, out, cap, needed))
}

unsafe fn file_list<T: Unit>(
    dir: *const T,
    style: u32,
    out: *mut T,
    cap: u32,
    needed: *mut u32,
) -> Api<()> {
    if style & !0x33 != 0 || style & 3 == 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let dir = T::input(dir).unwrap_or_else(|| format!(r"{}\inf", WINDOWS_DIR));
    if dir.is_empty() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let host = crate::path::to_host(&dir).ok_or(3u32)?;
    if host.is_file() {
        return Err(267);
    }
    let entries = std::fs::read_dir(host).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            3u32
        } else {
            5u32
        }
    })?;
    let mut names = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|_| 30u32)?;
        if !entry.file_type().is_ok_and(|kind| kind.is_file()) {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if !name.to_ascii_lowercase().ends_with(".inf") {
            continue;
        }
        let path = format!(r"{}\{}", dir.trim_end_matches(['\\', '/']), name);
        if read_inf(&path, None, 1, false).is_ok_and(|f| style & f.style != 0) {
            names.push(name);
        }
    }
    names.sort_by_cached_key(|s| s.to_lowercase());
    let mut multi = Vec::new();
    for name in names {
        multi.extend(T::encode(&name));
        multi.push(T::default());
    }
    multi.push(T::default());
    emit(&multi, out, cap, needed)
}
pub unsafe extern "win64" fn SetupGetInfFileListA(
    dir: LPCSTR,
    style: u32,
    out: LPSTR,
    cap: u32,
    needed: *mut u32,
) -> BOOL {
    result(file_list(dir, style, out, cap, needed))
}
pub unsafe extern "win64" fn SetupGetInfFileListW(
    dir: LPCWSTR,
    style: u32,
    out: LPWSTR,
    cap: u32,
    needed: *mut u32,
) -> BOOL {
    result(file_list(dir, style, out, cap, needed))
}
