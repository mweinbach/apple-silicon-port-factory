//! Private SetupAPI file log updates. The guest log must be a recognized
//! text log before it can be edited, even with SPFILELOG_FORCENEW.
//! The permissive read-only INF parser can also query unknown extensions.
//! See Microsoft Learn SetupLogFileW and SetupRemoveFileLogEntryW.
use super::super::{store, MAX_INF_BYTES};
use super::*;
use crate::misc::setupapi::staged::{target_path, Pending};
use crate::types::err::{ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, ERROR_SHARING_VIOLATION};
use std::collections::HashSet;
use std::ops::Range;

pub(super) fn media_section(section: &str) -> bool {
    section.eq_ignore_ascii_case("Files.WinNt")
        || section.eq_ignore_ascii_case("Files.SystemPartition")
}

fn parse(path: &str, bytes: &[u8]) -> Api<Arc<InfFile>> {
    if bytes.len() as u64 > MAX_INF_BYTES {
        return Err(ERROR_NOT_ENOUGH_MEMORY);
    }
    InfFile::parse(path.to_owned(), bytes, None, INF_STYLE_OLDNT)
        .map(Arc::new)
        .map_err(|(e, _)| e)
}

fn decode(bytes: &[u8]) -> Api<String> {
    if bytes.starts_with(&[0xff, 0xfe]) && bytes.len() % 2 == 0 {
        let units = bytes[2..]
            .chunks_exact(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .collect::<Vec<_>>();
        String::from_utf16(&units).map_err(|_| ERROR_NOT_SUPPORTED)
    } else {
        std::str::from_utf8(bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes))
            .map(str::to_owned)
            .map_err(|_| ERROR_NOT_SUPPORTED)
    }
}

fn encode(text: &str, prior: &[u8]) -> Vec<u8> {
    if prior.starts_with(&[0xff, 0xfe]) {
        return [0xff, 0xfe]
            .into_iter()
            .chain(text.encode_utf16().flat_map(u16::to_le_bytes))
            .collect();
    }
    let mut bytes = Vec::new();
    if prior.starts_with(&[0xef, 0xbb, 0xbf]) {
        bytes.extend_from_slice(&prior[..3]);
    }
    bytes.extend_from_slice(text.as_bytes());
    bytes
}

fn quoted(value: &str) -> String {
    format!("\"{}\"", value.replace('"', "\"\""))
}

fn consume<'a>(raw: &'a str, text: &str) -> Api<&'a str> {
    let start = raw.trim_start();
    let suffix = if start.starts_with('"') {
        start.strip_prefix(&quoted(text))
    } else {
        if text.contains(['\r', '\n', '"', ',', ';', '=']) {
            return Err(ERROR_NOT_SUPPORTED);
        }
        start.strip_prefix(text)
    };
    suffix.map(str::trim_start).ok_or(ERROR_NOT_SUPPORTED)
}

fn validate_entry(raw: &str, line: &Line, media: bool) -> Api<String> {
    let key = &line.field(0).ok_or(ERROR_NOT_SUPPORTED)?.text;
    let fields = &line.values;
    if key.is_empty()
        || !matches!(fields.len(), 2 | 5)
        || fields[0].text.is_empty()
        || u32::from_str_radix(fields[1].text.trim(), 16).is_err()
        || media && fields.len() == 5 && !fields[2].text.starts_with('\\')
    {
        return Err(ERROR_NOT_SUPPORTED);
    }
    let mut rest = consume(raw, key)?;
    for (index, field) in fields.iter().enumerate() {
        let separator = if index == 0 { '=' } else { ',' };
        rest = consume(
            rest.strip_prefix(separator).ok_or(ERROR_NOT_SUPPORTED)?,
            &field.text,
        )?;
    }
    if !rest.is_empty() && !rest.starts_with(';') {
        return Err(ERROR_NOT_SUPPORTED);
    }
    Ok(key.to_lowercase())
}

// All offsets refer to the original text, so editing one record preserves
// comments, whitespace, line endings and other records byte-for-byte.
#[derive(Default)]
struct Location {
    section: Option<Range<usize>>,
    entry: Option<Range<usize>>,
}

fn locate(file: &InfFile, text: &str, section: &str, target: Option<&str>) -> Api<Location> {
    let mut seen = HashSet::new();
    let mut keys = HashSet::new();
    let mut loc = Location::default();
    let mut current = None;
    let mut active = false;
    let mut offset = 0;
    if text.contains(['\0', '\u{1a}']) {
        return Err(ERROR_NOT_SUPPORTED);
    }
    let sought = target.map(str::to_lowercase);
    for raw in text.split_inclusive('\n') {
        let start = offset;
        offset += raw.len();
        let item = raw.trim();
        if item.is_empty() || item.starts_with(';') {
            continue;
        }
        if let Some(rest) = item.strip_prefix('[') {
            let (name, trailing) = rest.split_once(']').ok_or(ERROR_NOT_SUPPORTED)?;
            if name.is_empty()
                || !seen.insert(name.to_lowercase())
                || !(trailing.is_empty() || trailing.trim_start().starts_with(';'))
            {
                return Err(ERROR_NOT_SUPPORTED);
            }
            let index = file.section_index(name).ok_or(ERROR_NOT_SUPPORTED)?;
            current = Some((index, 0usize));
            keys.clear();
            if active {
                loc.section.as_mut().unwrap().end = start;
            }
            active = name.eq_ignore_ascii_case(section);
            if active {
                loc.section = Some(start..text.len());
            }
            continue;
        }
        let (index, number) = current.as_mut().ok_or(ERROR_NOT_SUPPORTED)?;
        let group = &file.sections[*index];
        let line = group.lines.get(*number).ok_or(ERROR_NOT_SUPPORTED)?;
        let name = validate_entry(item, line, media_section(&group.name))?;
        *number += 1;
        if active && sought.as_ref() == Some(&name) {
            loc.entry = Some(start..offset)
        }
        if !keys.insert(name) {
            return Err(ERROR_NOT_SUPPORTED);
        }
    }
    Ok(loc)
}

pub(super) fn open(name: String, force: bool) -> Api<Log> {
    let target = target_path(&name)?;
    let content = match store::read_file(&target, MAX_INF_BYTES) {
        Ok(content) => Some(content),
        Err(ERROR_FILE_NOT_FOUND) => None,
        Err(e) => return Err(e),
    };
    let existing = content.as_deref().unwrap_or_default();
    let mut file = parse(&name, existing)?;
    locate(&file, &decode(existing)?, "", None)?;
    let bytes = if force || content.is_none() {
        // Use UTF-16LE for a new log so arbitrary guest names round trip.
        let bytes = vec![0xff, 0xfe];
        file = parse(&name, &bytes)?;
        replace(&name, content.as_deref(), &bytes)?;
        bytes
    } else {
        content.unwrap()
    };
    Ok(Log {
        file,
        original: Some(bytes),
    })
}

fn replace(path: &str, old: Option<&[u8]>, new: &[u8]) -> Api<()> {
    let pending = Pending::new(path, "log")?;
    pending.write(new)?;
    if let Some(old) = old {
        if store::read_file(&target_path(path)?, MAX_INF_BYTES)? != old {
            return Err(ERROR_SHARING_VIOLATION);
        }
    }
    pending.publish(old.is_some())
}

fn required<T: Unit>(text: *const T) -> Api<String> {
    T::input(text)
        .filter(|s| !s.is_empty() && valid_field(s))
        .ok_or(ERROR_INVALID_PARAMETER)
}
fn optional<T: Unit>(text: *const T) -> Api<String> {
    if text.is_null() {
        return Ok(String::new());
    }
    T::input(text)
        .filter(|s| valid_field(s))
        .ok_or(ERROR_INVALID_PARAMETER)
}
fn valid_field(s: &str) -> bool {
    s.encode_utf16().count() <= 511 && !s.contains(['\r', '\n', '\u{1a}'])
}
fn section_name<T: Unit>(name: *const T) -> Api<String> {
    let s = required(name)?;
    if s.contains(['[', ']']) || s.encode_utf16().count() > 255 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    Ok(s)
}

fn update(handle: HANDLE, section: &str, target: Option<&str>, entry: Option<String>) -> Api<()> {
    let mut table = logs().lock().unwrap();
    let item = table
        .get_mut(&(handle as usize))
        .ok_or(ERROR_INVALID_HANDLE)?;
    let prior = item.original.as_ref().ok_or(ERROR_ACCESS_DENIED)?;
    let mut text = decode(prior)?;
    let loc = locate(&item.file, &text, section, target)?;
    if let Some(entry) = entry {
        if let Some(range) = loc.entry {
            text.replace_range(range, &entry);
        } else {
            let at = loc.section.as_ref().map_or(text.len(), |s| s.end);
            let mut addition = String::new();
            if at > 0 && !text[..at].ends_with('\n') {
                addition.push_str("\r\n");
            }
            if loc.section.is_none() {
                addition.push_str(&format!("[{section}]\r\n"));
            }
            addition.push_str(&entry);
            text.insert_str(at, &addition);
        }
    } else {
        let group = loc.section.ok_or(SECTION_NOT_FOUND)?;
        let range = if target.is_some() {
            loc.entry.ok_or(LINE_NOT_FOUND)?
        } else {
            if section.eq_ignore_ascii_case("Main") {
                return Err(ERROR_ACCESS_DENIED);
            }
            group
        };
        text.replace_range(range, "");
    }
    let bytes = encode(&text, prior);
    let file = parse(&item.file.filename, &bytes)?;
    locate(&file, &text, section, target)?;
    replace(&file.filename, Some(prior), &bytes)?;
    *item = Log {
        file,
        original: Some(bytes),
    };
    Ok(())
}

unsafe fn append<T: Unit>(
    handle: HANDLE,
    section: *const T,
    source: *const T,
    target: *const T,
    checksum: u32,
    tag: *const T,
    description: *const T,
    extra: *const T,
    flags: u32,
) -> Api<()> {
    if flags & !1 != 0 {
        return Err(ERROR_INVALID_FLAGS);
    }
    let section = section_name(section)?;
    let source = required(source)?;
    let target = required(target)?;
    let fields = [optional(extra)?, optional(description)?, optional(tag)?];
    let mut entry = format!("{} = {},\"{checksum:x}\"", quoted(&target), quoted(&source));
    if fields.iter().any(|s| !s.is_empty()) {
        // The reserved media sections use the source-directory variant.
        // Do not emit a record that the legacy reader would misinterpret.
        if media_section(&section) {
            return Err(ERROR_NOT_SUPPORTED);
        }
        for field in fields {
            entry.push(',');
            entry.push_str(&quoted(&field));
        }
    }
    entry.push_str("\r\n");
    update(handle, &section, Some(&target), Some(entry))
}

unsafe fn remove<T: Unit>(handle: HANDLE, section: *const T, target: *const T) -> Api<()> {
    let section = section_name(section)?;
    let key = if target.is_null() {
        None
    } else {
        Some(required(target)?)
    };
    update(handle, &section, key.as_deref(), None)
}

macro_rules! file_log {
    ($add:ident,$remove:ident,$string:ty) => {
        pub unsafe extern "win64" fn $add(
            handle: HANDLE,
            section: $string,
            source: $string,
            target: $string,
            checksum: u32,
            tag: $string,
            description: $string,
            extra: $string,
            flags: u32,
        ) -> BOOL {
            result(append(
                handle,
                section,
                source,
                target,
                checksum,
                tag,
                description,
                extra,
                flags,
            ))
        }
        pub unsafe extern "win64" fn $remove(
            handle: HANDLE,
            section: $string,
            target: $string,
        ) -> BOOL {
            result(remove(handle, section, target))
        }
    };
}
file_log!(SetupLogFileA, SetupRemoveFileLogEntryA, LPCSTR);
file_log!(SetupLogFileW, SetupRemoveFileLogEntryW, LPCWSTR);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::setupapi::file_sections::tests::TestMount;
    use crate::strings::to_wide_z;
    use crate::teb::last_error;
    use std::ptr::{null, null_mut};
    #[test]
    fn writable_log_roundtrip_preserves_comments_and_refuses_stale_updates() {
        let mut mount = TestMount::new();
        let original = b"; existing comment\n[Main]\nx = \"file\",\"a\"\n";
        let name = mount.write("files.log", original);
        let path = to_wide_z(&name);
        let disk = crate::path::to_host(&name).unwrap();
        let section = to_wide_z("Media");
        let key = to_wide_z("item = 7, \"α\"");
        unsafe {
            let handle = SetupInitializeFileLogW(path.as_ptr(), 0);
            assert_ne!(handle, INVALID_HANDLE_VALUE);
            assert_eq!(
                SetupInitializeFileLogW(path.as_ptr(), 0),
                INVALID_HANDLE_VALUE
            );
            assert_eq!(last_error(), ERROR_SHARING_VIOLATION);
            assert_eq!(
                SetupLogFileW(
                    handle,
                    section.as_ptr(),
                    to_wide_z("file.sys").as_ptr(),
                    key.as_ptr(),
                    0x1234,
                    to_wide_z("tag").as_ptr(),
                    to_wide_z("Setup, Disk").as_ptr(),
                    to_wide_z("note").as_ptr(),
                    0
                ),
                TRUE
            );
            let added = std::fs::read(&disk).unwrap();
            assert!(added.starts_with(original));
            assert_eq!(SetupTerminateFileLog(handle), TRUE);
            let handle = SetupInitializeFileLogW(path.as_ptr(), 0);
            for (info, expect) in ["file.sys", "1234", "tag", "Setup, Disk", "note"]
                .iter()
                .enumerate()
            {
                let mut data = [0u16; 32];
                assert_eq!(
                    SetupQueryFileLogW(
                        handle,
                        section.as_ptr(),
                        key.as_ptr(),
                        info as u32,
                        data.as_mut_ptr(),
                        32,
                        null_mut()
                    ),
                    TRUE
                );
                assert_eq!(crate::strings::from_wide(data.as_ptr()), *expect);
            }
            assert_eq!(
                SetupRemoveFileLogEntryW(handle, section.as_ptr(), key.as_ptr()),
                TRUE
            );
            assert_eq!(
                SetupRemoveFileLogEntryW(handle, section.as_ptr(), null()),
                TRUE
            );
            assert_eq!(std::fs::read(&disk).unwrap(), original);
            std::fs::write(&disk, b"foreign").unwrap();
            assert_eq!(
                SetupRemoveFileLogEntryA(handle, b"Main\0".as_ptr(), b"x\0".as_ptr()),
                FALSE
            );
            assert_eq!(last_error(), ERROR_SHARING_VIOLATION);
            assert_eq!(SetupTerminateFileLog(handle), TRUE);
            assert_eq!(std::fs::read(&disk).unwrap(), b"foreign");
        }
    }

    #[test]
    fn force_new_requires_a_recognized_log() {
        let mut mount = TestMount::new();
        for (i, data) in [
            b"[Section]\nentry = \"bad\",\"ff\",\"unknown\"\n".as_slice(),
            b"[Section]\nentry = \"bad\",\"ff\"\x1aopaque",
            b"[Section]\nentry = \"bad\",\"ff",
            b"[Section]\nentry = \"bad\",\"ff\"\nENTRY = \"again\",\"c\"",
        ]
        .into_iter()
        .enumerate()
        {
            let name = mount.write(&format!("{i}.log"), data);
            let filename = to_wide_z(&name);
            unsafe {
                assert_eq!(
                    SetupInitializeFileLogW(filename.as_ptr(), FORCE_NEW),
                    INVALID_HANDLE_VALUE
                );
            }
            assert_eq!(
                std::fs::read(crate::path::to_host(&name).unwrap()).unwrap(),
                data
            );
        }
    }
}
