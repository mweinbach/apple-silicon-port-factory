//! Private file logs on the guest filesystem. ABI and flags from Wine
//! 12.0-rc2 include/setupapi.h, copyright 2000 James Hatheway, 2007 Juan Lang.
//! Query contracts follow Microsoft Learn, SetupInitializeFileLog,
//! SetupQueryFileLog and SetupTerminateFileLog. Microsoft KB 164471,
//! 196603 and 199835 describe the two- and five-field legacy setup.log records.
//! SPDX-License-Identifier: LGPL-2.1-or-later
use super::{
    emit_string, read_inf, result, set_err, Api, InfFile, Line, Unit, LINE_NOT_FOUND,
    SECTION_NOT_FOUND,
};
use crate::types::err::{
    ERROR_INVALID_FLAGS, ERROR_INVALID_HANDLE, ERROR_INVALID_PARAMETER, ERROR_NOT_ENOUGH_MEMORY,
    ERROR_NOT_SUPPORTED,
};
use crate::types::*;
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

const SYSTEM_LOG: u32 = 1;
const FORCE_NEW: u32 = 2;
const QUERY_ONLY: u32 = 4;
const INF_STYLE_OLDNT: u32 = 1;

const SOURCE_FILENAME: u32 = 0;
const CHECKSUM: u32 = 1;
const DISK_TAGFILE: u32 = 2;
const DISK_DESCRIPTION: u32 = 3;
const OTHER_INFO: u32 = 4;

// HSPFILELOG is independent of HINF. Keep an immutable snapshot for the
// duration of a query, even if the guest terminates its handle concurrently.
mod write;
pub use write::{SetupLogFileA, SetupLogFileW, SetupRemoveFileLogEntryA, SetupRemoveFileLogEntryW};

struct Log {
    file: Arc<InfFile>,
    // None for immutable query-only snapshots.
    original: Option<Vec<u8>>,
}

fn logs() -> &'static Mutex<HashMap<usize, Log>> {
    static LOGS: OnceLock<Mutex<HashMap<usize, Log>>> = OnceLock::new();
    LOGS.get_or_init(|| Mutex::new(HashMap::new()))
}

unsafe fn open_log<T: Unit>(name: *const T, flags: u32) -> Api<HANDLE> {
    static NEXT: AtomicUsize = AtomicUsize::new(0x464c_0000_0001);

    if flags & !(SYSTEM_LOG | FORCE_NEW | QUERY_ONLY) != 0 {
        return Err(ERROR_INVALID_FLAGS);
    }
    let system = flags & SYSTEM_LOG != 0;
    if system != name.is_null() || (system && flags & FORCE_NEW != 0) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if system {
        if flags & QUERY_ONLY == 0 {
            return Err(crate::types::err::ERROR_ACCESS_DENIED);
        }
        log::warn!("SetupInitializeFileLog: system log unavailable, flags={flags:#x}");
        return Err(ERROR_NOT_SUPPORTED);
    }
    if flags & (QUERY_ONLY | FORCE_NEW) == (QUERY_ONLY | FORCE_NEW) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let name = T::input(name)
        .filter(|s| !s.is_empty())
        .ok_or(ERROR_INVALID_PARAMETER)?;
    // Resolve bare filenames against the guest current directory, bypassing
    // the usual INF search through Windows\inf and System32.
    let name = crate::path::absolute(&name);
    let mut logs = logs().lock().unwrap();
    logs.try_reserve(1).map_err(|_| ERROR_NOT_ENOUGH_MEMORY)?;
    let log = if flags & QUERY_ONLY != 0 {
        let file = read_inf(&name, None, INF_STYLE_OLDNT, false).map_err(|(code, _)| code)?;
        Log {
            file: Arc::new(file),
            original: None,
        }
    } else {
        if logs
            .values()
            .any(|item| item.original.is_some() && item.file.filename.eq_ignore_ascii_case(&name))
        {
            return Err(crate::types::err::ERROR_SHARING_VIOLATION);
        }
        write::open(name, flags & FORCE_NEW != 0)?
    };
    let handle = NEXT.fetch_add(1, Ordering::Relaxed);
    logs.insert(handle, log);
    Ok(handle as HANDLE)
}

unsafe fn initialize<T: Unit>(name: *const T, flags: u32) -> HANDLE {
    match open_log(name, flags) {
        Ok(handle) => {
            set_err(0);
            handle
        }
        Err(error) => {
            set_err(error);
            INVALID_HANDLE_VALUE
        }
    }
}

pub unsafe extern "win64" fn SetupInitializeFileLogA(name: LPCSTR, flags: u32) -> HANDLE {
    initialize(name, flags)
}

pub unsafe extern "win64" fn SetupInitializeFileLogW(name: LPCWSTR, flags: u32) -> HANDLE {
    initialize(name, flags)
}

pub unsafe extern "win64" fn SetupTerminateFileLog(handle: HANDLE) -> BOOL {
    let removed = logs().lock().unwrap().remove(&(handle as usize));
    result(removed.map(|_| ()).ok_or(ERROR_INVALID_HANDLE))
}

fn record<'a>(file: &'a InfFile, section: &str, target: &str) -> Api<&'a Line> {
    let index = file.section_index(section).ok_or(SECTION_NOT_FOUND)?;
    file.sections[index]
        .lines
        .iter()
        .find(|line| {
            // The INF parser also treats a lone value without '=' as field
            // zero. A file log needs an actual target key, including for a
            // record whose value is empty. Compare literal names, not DIRIDs.
            line.field(0).is_some_and(|key| {
                !line
                    .values
                    .first()
                    .is_some_and(|value| std::ptr::eq(key, value))
                    && key.text.eq_ignore_ascii_case(target)
            })
        })
        .ok_or(LINE_NOT_FOUND)
}

fn value<'a>(line: &'a Line, section: &str, info: u32) -> Api<&'a str> {
    let fields = &line.values;
    let media_record = fields.len() == 5
        && fields[2].text.starts_with('\\')
        && (section.eq_ignore_ascii_case("Files.WinNt")
            || section.eq_ignore_ascii_case("Files.SystemPartition"));
    // A legacy OEM record stores the source directory third, description
    // fourth, and tag filename fifth. Do not use the SetupFileLogInfo
    // ordinal as a column number or guess a mapping for private extensions.
    let index = match info {
        SOURCE_FILENAME | CHECKSUM => info as usize,
        DISK_TAGFILE if media_record => 4,
        DISK_TAGFILE | DISK_DESCRIPTION | OTHER_INFO
            if !write::media_section(section) && fields.len() == 5 =>
        {
            match info {
                DISK_TAGFILE => 4,
                DISK_DESCRIPTION => 3,
                _ => 2,
            }
        }
        DISK_DESCRIPTION if media_record => 3,
        _ if fields.iter().skip(2).all(|f| f.text.is_empty()) => return Ok(""),
        _ => {
            log::warn!(
                "SetupQueryFileLog: unsupported record extension, info={info}, fields={}",
                fields.len()
            );
            return Err(ERROR_NOT_SUPPORTED);
        }
    };
    Ok(fields.get(index).map_or("", |f| &f.text))
}

unsafe fn query<T: Unit>(
    handle: HANDLE,
    section: *const T,
    target: *const T,
    info: u32,
    data: *mut T,
    capacity: u32,
    required: *mut u32,
) -> Api<()> {
    let file = logs()
        .lock()
        .unwrap()
        .get(&(handle as usize))
        .map(|log| log.file.clone())
        .ok_or(ERROR_INVALID_HANDLE)?;
    if info > OTHER_INFO {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let section = T::input(section)
        .filter(|s| !s.is_empty())
        .ok_or(ERROR_INVALID_PARAMETER)?;
    let target = T::input(target)
        .filter(|s| !s.is_empty())
        .ok_or(ERROR_INVALID_PARAMETER)?;
    let line = record(&file, &section, &target)?;
    emit_string(value(line, &section, info)?, data, capacity, required)
}

pub unsafe extern "win64" fn SetupQueryFileLogA(
    handle: HANDLE,
    section: LPCSTR,
    target: LPCSTR,
    info: u32,
    data: LPSTR,
    capacity: u32,
    required: *mut u32,
) -> BOOL {
    result(query(
        handle, section, target, info, data, capacity, required,
    ))
}

pub unsafe extern "win64" fn SetupQueryFileLogW(
    handle: HANDLE,
    section: LPCWSTR,
    target: LPCWSTR,
    info: u32,
    data: LPWSTR,
    capacity: u32,
    required: *mut u32,
) -> BOOL {
    result(query(
        handle, section, target, info, data, capacity, required,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::setupapi::file_sections::tests::TestMount;
    use crate::misc::setupapi::{SetupCloseInfFile, SetupOpenInfFileW};
    use crate::strings::to_wide_z;
    use crate::teb::last_error;
    use crate::types::err::{ERROR_FILE_NOT_FOUND, ERROR_INSUFFICIENT_BUFFER};
    use std::ffi::CString;
    use std::ptr::{null, null_mut};

    const LOG: &[u8] = br#"[Files.WinNt]
\Windows\renamed.sys = "Source.sys","4fc3","\","Test, Disk","media.tag"
\Windows\basic.sys = "original.sys"," 4f35"
\Windows\more.sys = "more.sys","fef","\drivers","Second Disk",""
unknown = "file","12","not a source directory","private","data"
[Archive]
renamed.sys = "%10%\literal.sys","a8"
empty =
attribute = "source.sys","fd","private"
no-equals
"#;
    const SECTION: LPCSTR = b"FILES.winNT\0".as_ptr();
    const TARGET: LPCSTR = b"\\windows\\RENAMED.sys\0".as_ptr();

    #[test]
    fn legacy_media_fields_and_short_buffers_follow_the_log_layout() {
        let mut mount = TestMount::new();
        let name = CString::new(mount.write("setup.log", LOG)).unwrap();
        unsafe {
            let log = SetupInitializeFileLogA(name.as_ptr().cast(), QUERY_ONLY);
            assert_ne!(log, INVALID_HANDLE_VALUE);
            let basic = b"\\Windows\\basic.sys\0".as_ptr();
            let more = b"\\Windows\\more.sys\0".as_ptr();
            for (target, info, expected) in [
                (TARGET, SOURCE_FILENAME, "Source.sys"),
                (TARGET, CHECKSUM, "4fc3"),
                (TARGET, DISK_TAGFILE, "media.tag"),
                (TARGET, DISK_DESCRIPTION, "Test, Disk"),
                (basic, CHECKSUM, " 4f35"),
                (basic, DISK_DESCRIPTION, ""),
                (more, DISK_TAGFILE, ""),
                (more, DISK_DESCRIPTION, "Second Disk"),
            ] {
                let mut need = 0;
                let mut data = [0xccu8; 24];
                let len = expected.len() + 1;
                assert_eq!(
                    SetupQueryFileLogA(log, SECTION, target, info, null_mut(), 7, &mut need),
                    TRUE
                );
                assert_eq!(need as usize, len);
                need = 0;
                assert_eq!(
                    SetupQueryFileLogA(
                        log,
                        SECTION,
                        target,
                        info,
                        data.as_mut_ptr(),
                        len as u32 - 1,
                        &mut need
                    ),
                    FALSE
                );
                assert_eq!(last_error(), ERROR_INSUFFICIENT_BUFFER);
                assert_eq!(need as usize, len);
                assert_eq!(data, [0xcc; 24]);
                assert_eq!(
                    SetupQueryFileLogA(
                        log,
                        SECTION,
                        target,
                        info,
                        data.as_mut_ptr(),
                        need,
                        null_mut()
                    ),
                    TRUE
                );
                assert_eq!(&data[..len - 1], expected.as_bytes());
                assert_eq!(&data[len - 1..=len], &[0, 0xcc]);
            }
            assert_eq!(SetupTerminateFileLog(log), TRUE);
        }
    }

    #[test]
    fn utf16_queries_count_code_units_and_do_not_expand_file_names() {
        let mut mount = TestMount::new();
        let bytes: Vec<_> = "\u{feff}[Named]\r\nitem = \"Ω🧰%10%\",\"002e\"\r\n"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        let name = to_wide_z(&mount.write("unicode.log", &bytes));
        let section = to_wide_z("Named");
        let key = to_wide_z("item");
        let expected = to_wide_z("Ω🧰%10%");
        unsafe {
            let log = SetupInitializeFileLogW(name.as_ptr(), QUERY_ONLY);
            assert_ne!(log, INVALID_HANDLE_VALUE);
            let mut raw = [0xccu8; 40];
            let mut size = [0xaau8; 6];
            let dst = raw.as_mut_ptr().add(1).cast::<u16>();
            let need = size.as_mut_ptr().add(1).cast::<u32>();
            assert_eq!(
                SetupQueryFileLogW(
                    log,
                    section.as_ptr(),
                    key.as_ptr(),
                    SOURCE_FILENAME,
                    dst,
                    expected.len() as u32,
                    need
                ),
                TRUE
            );
            assert_eq!(need.read_unaligned() as usize, expected.len());
            assert_eq!((size[0], size[5]), (0xaa, 0xaa));
            assert_eq!((raw[0], raw[1 + expected.len() * 2]), (0xcc, 0xcc));
            for (i, unit) in expected.iter().enumerate() {
                assert_eq!(dst.add(i).read_unaligned(), *unit);
            }
            for info in [DISK_TAGFILE, DISK_DESCRIPTION, OTHER_INFO] {
                assert_eq!(
                    SetupQueryFileLogW(log, section.as_ptr(), key.as_ptr(), info, dst, 1, need),
                    TRUE
                );
                assert_eq!(dst.read_unaligned(), 0);
                assert_eq!(need.read_unaligned(), 1);
            }
            assert_eq!(SetupTerminateFileLog(log), TRUE);
        }
    }

    #[test]
    fn empty_values_missing_keys_unsupported_extensions_and_stale_handles_are_distinct() {
        let mut mount = TestMount::new();
        let name = to_wide_z(&mount.write("other.log", LOG));
        let archive = b"Archive\0".as_ptr();
        let empty = b"empty\0".as_ptr();
        unsafe {
            let log = SetupInitializeFileLogW(name.as_ptr(), QUERY_ONLY);
            let second = SetupInitializeFileLogW(name.as_ptr(), QUERY_ONLY);
            assert_ne!(second, INVALID_HANDLE_VALUE);
            assert_ne!(log, second);
            let inf = SetupOpenInfFileW(name.as_ptr(), null(), INF_STYLE_OLDNT, null_mut());
            assert_ne!(log, INVALID_HANDLE_VALUE);
            assert_ne!(inf, INVALID_HANDLE_VALUE);
            assert_ne!(inf, log);
            assert_eq!(SetupTerminateFileLog(inf), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_HANDLE);
            SetupCloseInfFile(log);
            let mut need = 0;
            let mut data = [0xccu8; 32];
            assert_eq!(
                SetupQueryFileLogA(
                    log,
                    archive,
                    empty,
                    SOURCE_FILENAME,
                    data.as_mut_ptr(),
                    1,
                    &mut need
                ),
                TRUE
            );
            assert_eq!(need, 1);
            assert_eq!(&data[..2], &[0, 0xcc]);
            for (handle, section, target, info, error) in [
                (inf, SECTION, TARGET, SOURCE_FILENAME, ERROR_INVALID_HANDLE),
                (
                    log,
                    null(),
                    TARGET,
                    SOURCE_FILENAME,
                    ERROR_INVALID_PARAMETER,
                ),
                (
                    log,
                    SECTION,
                    null(),
                    SOURCE_FILENAME,
                    ERROR_INVALID_PARAMETER,
                ),
                (
                    log,
                    SECTION,
                    TARGET,
                    OTHER_INFO + 1,
                    ERROR_INVALID_PARAMETER,
                ),
                (log, SECTION, TARGET, u32::MAX, ERROR_INVALID_PARAMETER),
                (
                    log,
                    b"absent\0".as_ptr(),
                    TARGET,
                    CHECKSUM,
                    SECTION_NOT_FOUND,
                ),
                (log, archive, TARGET, CHECKSUM, LINE_NOT_FOUND),
                (
                    log,
                    archive,
                    b"no-equals\0".as_ptr(),
                    CHECKSUM,
                    LINE_NOT_FOUND,
                ),
                (
                    log,
                    archive,
                    b"attribute\0".as_ptr(),
                    DISK_TAGFILE,
                    ERROR_NOT_SUPPORTED,
                ),
                (log, SECTION, TARGET, OTHER_INFO, ERROR_NOT_SUPPORTED),
                (
                    log,
                    SECTION,
                    b"unknown\0".as_ptr(),
                    DISK_TAGFILE,
                    ERROR_NOT_SUPPORTED,
                ),
            ] {
                need = u32::MAX;
                data.fill(0xcc);
                assert_eq!(
                    SetupQueryFileLogA(
                        handle,
                        section,
                        target,
                        info,
                        data.as_mut_ptr(),
                        32,
                        &mut need
                    ),
                    FALSE
                );
                assert_eq!(last_error(), error);
                assert_eq!(need, u32::MAX);
                assert_eq!(data, [0xcc; 32]);
            }
            SetupCloseInfFile(inf);
            assert_eq!(SetupTerminateFileLog(log), TRUE);
            assert_eq!(
                SetupQueryFileLogA(log, SECTION, TARGET, CHECKSUM, null_mut(), 0, &mut need),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INVALID_HANDLE);
            assert_eq!(SetupTerminateFileLog(log), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_HANDLE);
            assert_eq!(
                SetupQueryFileLogA(
                    second,
                    archive,
                    b"renamed.sys\0".as_ptr(),
                    SOURCE_FILENAME,
                    data.as_mut_ptr(),
                    32,
                    &mut need
                ),
                TRUE
            );
            assert_eq!(&data[..need as usize], b"%10%\\literal.sys\0");
            assert_eq!(SetupTerminateFileLog(second), TRUE);
        }
    }

    #[test]
    fn open_rejects_unrecognized_writable_logs_system_and_invalid_requests_without_replacing_inputs(
    ) {
        let mut mount = TestMount::new();
        let filename = mount.write("before.log", LOG);
        let name = to_wide_z(&filename);
        let missing = to_wide_z(&format!("{}\\missing.log", mount.root));
        unsafe {
            for (path, flags, error) in [
                (null(), QUERY_ONLY, ERROR_INVALID_PARAMETER),
                (
                    name.as_ptr(),
                    QUERY_ONLY | SYSTEM_LOG,
                    ERROR_INVALID_PARAMETER,
                ),
                (null(), SYSTEM_LOG | FORCE_NEW, ERROR_INVALID_PARAMETER),
                (null(), SYSTEM_LOG | QUERY_ONLY, ERROR_NOT_SUPPORTED),
                (name.as_ptr(), QUERY_ONLY | 8, ERROR_INVALID_FLAGS),
                (name.as_ptr(), 0, ERROR_NOT_SUPPORTED),
                (name.as_ptr(), FORCE_NEW, ERROR_NOT_SUPPORTED),
                (
                    name.as_ptr(),
                    FORCE_NEW | QUERY_ONLY,
                    ERROR_INVALID_PARAMETER,
                ),
                (missing.as_ptr(), QUERY_ONLY, ERROR_FILE_NOT_FOUND),
            ] {
                assert_eq!(SetupInitializeFileLogW(path, flags), INVALID_HANDLE_VALUE);
                assert_eq!(last_error(), error);
            }
        }
        assert_eq!(
            std::fs::read(crate::path::to_host(&filename).unwrap()).unwrap(),
            LOG
        );
    }

    #[test]
    fn file_log_exports_resolve_to_their_typed_handlers() {
        for (name, ptr) in [
            (
                "SetupInitializeFileLogA",
                SetupInitializeFileLogA as *const (),
            ),
            (
                "SetupInitializeFileLogW",
                SetupInitializeFileLogW as *const (),
            ),
            ("SetupQueryFileLogA", SetupQueryFileLogA as *const ()),
            ("SetupQueryFileLogW", SetupQueryFileLogW as *const ()),
            ("SetupTerminateFileLog", SetupTerminateFileLog as *const ()),
        ] {
            assert_eq!(crate::lookup("setupapi.dll", name), Some(ptr), "{name}");
        }
    }
}
