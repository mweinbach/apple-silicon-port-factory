//! Local VFS lookup for GetFileMUIPath. See Microsoft's GetFileMUIPath
//! contract in winnls.h and Wine 12.0-rc2 include/winnls.h for flag values.
//! https://learn.microsoft.com/windows/win32/api/winnls/nf-winnls-getfilemuipath

use super::*;
use crate::kernel32::string::{
    installed_ui_languages, resolve_lcid, resolve_locale_tag, ResolvedLocale,
};
use crate::ntdll::resource_language_order;
use std::collections::{BTreeMap, HashSet};

const LANGUAGE_ID: u32 = 4;
const LANGUAGE_NAME: u32 = 8;
const PREFERRED: u32 = 0x10;
const INSTALLED: u32 = 0x20;
const ALL: u32 = 0x40;
const NEUTRAL_FILE: u32 = 0x100;
const NON_NEUTRAL_FILE: u32 = 0x200;
const FORMAT: u32 = LANGUAGE_ID | LANGUAGE_NAME;
const FILTER: u32 = PREFERRED | INSTALLED | ALL;
const KIND: u32 = NEUTRAL_FILE | NON_NEUTRAL_FILE;
const MAX_LANGUAGE: u32 = 85;
const MAX_PATH: u32 = 260;

fn validate_flags(flags: u32) -> Result<(), u32> {
    if flags & !(FORMAT | FILTER | KIND) != 0
        || [FORMAT, FILTER, KIND]
            .iter()
            .any(|mask| (flags & mask).count_ones() > 1)
    {
        return Err(err::ERROR_INVALID_FLAGS);
    }
    Ok(())
}

fn valid_language_id(id: u32) -> bool {
    id <= u32::from(u16::MAX) && !matches!(id, 0 | 0x7f | 0x400 | 0x800 | 0xc00 | 0x1000 | 0x1400)
}

fn from_id(id: u32) -> Option<ResolvedLocale> {
    if !valid_language_id(id) {
        None
    } else if id == 9 {
        resolve_locale_tag("en")
    } else {
        resolve_lcid(id)
    }
}

fn from_name(name: &str) -> Option<ResolvedLocale> {
    // Only a single locale directory component may come from user input.
    if name.is_empty()
        || name.len() >= MAX_LANGUAGE as usize
        || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    {
        return None;
    }
    resolve_locale_tag(name).filter(|locale| !locale.invariant)
}

fn language(value: &str, flags: u32) -> Option<ResolvedLocale> {
    if flags & LANGUAGE_ID != 0 {
        if value.len() != 4 || !value.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        from_id(u32::from_str_radix(value, 16).ok()?)
    } else {
        from_name(value)
    }
}

fn candidates(folder: &str, flags: u32, requested: &str) -> Result<Vec<ResolvedLocale>, u32> {
    if !requested.is_empty() {
        return Ok(vec![language(requested, flags).ok_or(INVALID)?]);
    }
    if flags & (ALL | INSTALLED) == 0 {
        return Ok(resource_language_order(0)
            .into_iter()
            .filter_map(|id| from_id(u32::from(id)))
            .collect());
    }
    let Some(root) = crate::path::to_host(folder) else {
        return Ok(Vec::new());
    };
    let Ok(entries) = std::fs::read_dir(root) else {
        return Ok(Vec::new());
    };
    let installed = (flags & INSTALLED != 0).then(|| {
        installed_ui_languages()
            .into_iter()
            .map(|s| s.to_ascii_lowercase())
            .collect::<HashSet<_>>()
    });
    let mut found = BTreeMap::new();
    for entry in entries.flatten() {
        if !entry.file_type().is_ok_and(|ft| ft.is_dir()) {
            continue;
        }
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let Some(locale) = from_name(&name) else {
            continue;
        };
        if !locale.bcp47.eq_ignore_ascii_case(&name) {
            continue;
        }
        let key = name.to_ascii_lowercase();
        if installed.as_ref().is_some_and(|set| !set.contains(&key)) {
            continue;
        }
        found.insert(key, locale);
    }
    Ok(found.into_values().collect())
}

unsafe fn is_neutral(path: &str, flags: u32) -> bool {
    match flags & KIND {
        NEUTRAL_FILE => true,
        NON_NEUTRAL_FILE => false,
        _ => {
            // A missing file, plain text file or PE without RC Config is
            // searched under its original name. No MUI payload is opened.
            if !crate::path::to_host(path).is_some_and(|host| host.is_file()) {
                return false;
            }
            let mut bytes = [0u8; INFO_SIZE];
            let mut size = INFO_SIZE as u32;
            set(&mut bytes, 0, size);
            set(&mut bytes, 4, VERSION);
            query(
                QUERY_TYPE,
                to_wide_z(path).as_ptr(),
                bytes.as_mut_ptr(),
                &mut size,
            )
            .is_ok()
                && word(&bytes, 8) == FILE_MAIN
        }
    }
}

pub(crate) unsafe fn alternate_path(path: &str) -> Option<(String, String)> {
    locate(path, LANGUAGE_NAME | PREFERRED | NEUTRAL_FILE, "", 0).ok()
}

unsafe fn locate(
    path: &str,
    flags: u32,
    requested: &str,
    mut index: u64,
) -> Result<(String, String), u32> {
    let full = crate::path::absolute(path);
    let split = full.rfind('\\').ok_or(INVALID)? + 1;
    let (folder, file) = full.split_at(split);
    if file.is_empty()
        || file.contains(['*', '?', ':'])
        || crate::path::device_name(&full).is_some()
    {
        return Err(INVALID);
    }
    let languages = candidates(folder, flags, requested)?;
    let suffix = if is_neutral(&full, flags) { ".mui" } else { "" };
    for locale in languages {
        let text = if flags & LANGUAGE_ID != 0 {
            if !valid_language_id(locale.lcid) {
                continue;
            }
            format!("{:04x}", locale.lcid)
        } else {
            locale.bcp47.clone()
        };
        let path = format!("{folder}{}\\{file}{suffix}", locale.bcp47);
        if !crate::path::to_host(&path).is_some_and(|host| host.is_file()) {
            continue;
        }
        if index == 0 {
            return Ok((text, path));
        }
        index -= 1;
    }
    Err(err::ERROR_NO_MORE_FILES)
}

fn writable(ptr: usize, size: usize) -> bool {
    ptr != 0 && memory::guest_io_accessible(ptr, size, true)
}

unsafe fn output(
    flags: u32,
    source: LPCWSTR,
    language: LPWSTR,
    language_len: *mut u32,
    path: LPWSTR,
    path_len: *mut u32,
    cursor: *mut u64,
) -> Result<(), u32> {
    validate_flags(flags)?;
    if source.is_null()
        || !writable(language_len as usize, 4)
        || !writable(path_len as usize, 4)
        || !writable(cursor as usize, 8)
    {
        return Err(INVALID);
    }
    let lang_cap = u32::from_le_bytes(copy_in(language_len.cast())?);
    let path_cap = u32::from_le_bytes(copy_in(path_len.cast())?);
    if language.is_null() != (lang_cap == 0) || path.is_null() != (path_cap == 0) {
        return Err(err::ERROR_INSUFFICIENT_BUFFER);
    }
    let read = |ptr: LPCWSTR, units: usize| -> Result<String, u32> {
        let bytes = nul_terminated::<2>(ptr as usize, units * 2).ok_or(INVALID)?;
        let wide: Vec<_> = bytes
            .chunks_exact(2)
            .map(|b| u16::from_le_bytes([b[0], b[1]]))
            .collect();
        String::from_utf16(&wide).map_err(|_| INVALID)
    };
    let source = read(source, 0x8000)?;
    if source.is_empty() {
        return Err(INVALID);
    }
    if lang_cap == 0 && path_cap == 0 {
        // A size-only query reports capacities valid for the enumeration,
        // not a candidate length. It does not advance the enumerator.
        copy_out(language_len.cast(), &MAX_LANGUAGE.to_le_bytes())?;
        copy_out(path_len.cast(), &MAX_PATH.to_le_bytes())?;
        return Ok(());
    }
    let requested = if lang_cap == 0 {
        String::new()
    } else {
        read(language, lang_cap.min(MAX_LANGUAGE) as usize)?
    };
    let index = u64::from_le_bytes(copy_in(cursor.cast())?);
    let (tag, file) = locate(&source, flags, &requested, index)?;
    let (tag, file) = (to_wide_z(&tag), to_wide_z(&file));
    let fits = |dest: LPWSTR, cap: u32, len: usize| {
        cap == 0 || (len <= cap as usize && writable(dest as usize, 2 * len))
    };
    if !fits(language, lang_cap, tag.len()) || !fits(path, path_cap, file.len()) {
        return Err(err::ERROR_INSUFFICIENT_BUFFER);
    }
    // Validate both destinations before changing the caller's buffers.
    if lang_cap == 0 {
        copy_out(language_len.cast(), &MAX_LANGUAGE.to_le_bytes())?;
    } else {
        let bytes = std::slice::from_raw_parts(tag.as_ptr().cast(), tag.len() * 2);
        copy_out(language.cast(), bytes)?;
    }
    if path_cap == 0 {
        copy_out(path_len.cast(), &MAX_PATH.to_le_bytes())?;
    } else {
        let bytes = std::slice::from_raw_parts(file.as_ptr().cast(), file.len() * 2);
        copy_out(path.cast(), bytes)?;
        copy_out(path_len.cast(), &(file.len() as u32).to_le_bytes())?;
    }
    copy_out(cursor.cast(), &(index + 1).to_le_bytes())
}

pub(in crate::kernel32::module) unsafe fn get(
    flags: u32,
    source: LPCWSTR,
    language: LPWSTR,
    language_len: *mut u32,
    path: LPWSTR,
    path_len: *mut u32,
    cursor: *mut u64,
) -> BOOL {
    let saved = crate::teb::last_error();
    match output(
        flags,
        source,
        language,
        language_len,
        path,
        path_len,
        cursor,
    ) {
        Ok(()) => {
            set_err(saved);
            TRUE
        }
        Err(code) => {
            set_err(code);
            FALSE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mui_path_sizing_and_invalid_flags_keep_the_enumerator() {
        let source = to_wide_z(r"Q:\mui-local\sample.dll");
        let mut raw = [0xa5u8; 18];
        unsafe {
            let lang_len = raw.as_mut_ptr().add(1).cast::<u32>();
            let path_len = raw.as_mut_ptr().add(5).cast::<u32>();
            let cursor = raw.as_mut_ptr().add(9).cast::<u64>();
            lang_len.write_unaligned(0);
            path_len.write_unaligned(0);
            cursor.write_unaligned(7);
            assert_eq!(
                GetFileMUIPath(
                    0,
                    source.as_ptr(),
                    std::ptr::null_mut(),
                    lang_len,
                    std::ptr::null_mut(),
                    path_len,
                    cursor
                ),
                TRUE
            );
            assert_eq!(
                (
                    lang_len.read_unaligned(),
                    path_len.read_unaligned(),
                    cursor.read_unaligned()
                ),
                (85, 260, 7)
            );
            let saved = raw;
            for bits in [FORMAT, FILTER, KIND, 0x8000] {
                assert_eq!(
                    GetFileMUIPath(
                        bits,
                        source.as_ptr(),
                        std::ptr::null_mut(),
                        lang_len,
                        std::ptr::null_mut(),
                        path_len,
                        cursor
                    ),
                    FALSE
                );
                assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_FLAGS);
                assert_eq!(raw, saved);
            }
        }
        for invalid in [
            "0x09", "0000", "0400", "0800", "0c00", "1000", "1400", "fe+1",
        ] {
            assert!(language(invalid, LANGUAGE_ID).is_none());
        }
        assert!(language("..\\en-US", LANGUAGE_NAME).is_none());
        assert_eq!(language("0009", LANGUAGE_ID).unwrap().bcp47, "en");
    }

    #[test]
    fn mui_paths_use_the_guest_mount_and_only_advance_after_a_complete_write() {
        let dir = std::env::temp_dir().join(format!("port-mui-paths-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test(r"Q:\mui-local", &dir);
        for (folder, name) in [
            ("ja-JP", "sample.dll.mui"),
            ("en-US", "sample.dll.mui"),
            ("en", "note.txt"),
        ] {
            std::fs::create_dir(dir.join(folder)).unwrap();
            std::fs::write(dir.join(folder).join(name), b"local language data").unwrap();
        }
        let source = to_wide_z(r"Q:\mui-local\sample.dll");
        let mut lang = [0u16; 85];
        let mut path = [0x5555u16; 260];
        let mut n = 85;
        let mut m = 2;
        let mut index = 0;
        let flags = ALL | NEUTRAL_FILE;
        unsafe {
            let check =
                |lang: &mut [u16; 85], path: &mut [u16; 260], m: &mut u32, index: &mut u64| {
                    let mut n = 85;
                    GetFileMUIPath(
                        flags,
                        source.as_ptr(),
                        lang.as_mut_ptr(),
                        &mut n,
                        path.as_mut_ptr(),
                        m,
                        index,
                    )
                };
            assert_eq!(check(&mut lang, &mut path, &mut m, &mut index), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert_eq!((lang[0], path[0], m, index), (0, 0x5555, 2, 0));
            for (i, tag) in ["en-US", "ja-JP"].into_iter().enumerate() {
                m = 260;
                lang[0] = 0;
                assert_eq!(check(&mut lang, &mut path, &mut m, &mut index), TRUE);
                assert_eq!(from_wide(lang.as_ptr()), tag);
                let expected = format!(r"Q:\mui-local\{tag}\sample.dll.mui");
                assert_eq!(from_wide(path.as_ptr()), expected);
                assert_eq!(
                    (m, index),
                    (expected.encode_utf16().count() as u32 + 1, i as u64 + 1)
                );
            }
            lang[0] = 0;
            let previous = path;
            assert_eq!(check(&mut lang, &mut path, &mut m, &mut index), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_NO_MORE_FILES);
            assert_eq!((index, path), (2, previous));

            let source = to_wide_z(r"Q:\mui-local\note.txt");
            lang[..5].copy_from_slice(&to_wide_z("0009"));
            index = 0;
            m = 260;
            assert_eq!(
                GetFileMUIPath(
                    LANGUAGE_ID | NON_NEUTRAL_FILE,
                    source.as_ptr(),
                    lang.as_mut_ptr(),
                    &mut n,
                    path.as_mut_ptr(),
                    &mut m,
                    &mut index
                ),
                TRUE
            );
            assert_eq!(from_wide(lang.as_ptr()), "0009");
            assert_eq!(from_wide(path.as_ptr()), r"Q:\mui-local\en\note.txt");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}
