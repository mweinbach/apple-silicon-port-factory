//! File descriptions from the guest's version resources or file stem.
//! Behavior from ReactOS dll/win32/shlwapi/utils.cpp, Copyright 2023–24
//! Katayama Hirofumi MZ (LGPL-2.0-or-later). Resource reads use the
//! runtime VERSION parser so the subblock's actual type and bounds win.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use crate::advapi32::RegGetValueW;
use crate::kernel32::file::FILE_ATTRIBUTE_DIRECTORY;
use crate::kernel32::string::{mb_to_wide, wide_to_mb};
use crate::misc::shell32::{accessible, checked_units, PathFindFileNameW, PathRemoveExtensionW};
use crate::misc::version::{load_version_blob, query_ver_node};
use crate::strings::{to_wide_z, wupper};
use crate::types::*;
use std::ptr::{null, null_mut};

const LIMIT: usize = 32768;

fn version_value(bytes: &[u8], key: &str) -> Option<Vec<u16>> {
    let (offset, len, is_text) = query_ver_node(bytes, key)?;
    if !is_text {
        return None;
    }
    let data = bytes.get(offset..offset.checked_add(len.checked_mul(2)?)?)?;
    Some(
        data.chunks_exact(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .take_while(|&ch| ch != 0)
            .collect(),
    )
}

fn version_description(bytes: &[u8], key: Option<&str>) -> Option<Vec<u16>> {
    if let Some(value) = key.and_then(|k| version_value(bytes, k)) {
        return Some(value);
    }
    let translated = query_ver_node(bytes, r"\VarFileInfo\Translation")
        .filter(|&(_, len, is_text)| !is_text && len >= 4)
        .and_then(|(offset, _, _)| bytes.get(offset..offset + 4))
        .map(|v| {
            (
                u16::from_le_bytes([v[0], v[1]]),
                u16::from_le_bytes([v[2], v[3]]),
            )
        });
    translated
        .into_iter()
        .chain([(0x0409, 1200), (0x0409, 1252), (0x0409, 0)])
        .find_map(|(language, encoding)| {
            let field = format!(r"\StringFileInfo\{language:04X}{encoding:04X}\FileDescription");
            version_value(bytes, &field)
        })
}

unsafe fn registry_cuts() -> Option<Vec<u16>> {
    let key = to_wide_z(r"Software\Microsoft\Windows\CurrentVersion\Explorer\FileAssociation");
    let value = to_wide_z("CutList");
    let get = |data, size| {
        RegGetValueW(
            0x8000_0002usize as HANDLE,
            key.as_ptr(),
            value.as_ptr(),
            0x22, // RRF_RT_REG_SZ | RRF_RT_REG_MULTI_SZ
            null_mut(),
            data,
            size,
        )
    };
    let mut size = 0;
    if get(null_mut(), &mut size) != 0 || size as usize > LIMIT * 2 || size & 1 != 0 {
        return None;
    }
    let mut data = vec![0u16; size as usize / 2 + 2];
    if get(data.as_mut_ptr().cast(), &mut size) != 0 {
        return None;
    }
    Some(data)
}

unsafe fn trim_span(text: &[u16], supplied: LPCWSTR) -> (usize, usize) {
    let default_list = registry_cuts();
    let mut cuts = default_list.as_ref().map_or(supplied, |list| list.as_ptr());
    let mut remaining = LIMIT;
    while !cuts.is_null() && remaining > 0 {
        let Ok(suffix) = checked_units(cuts, remaining) else {
            break;
        };
        if suffix.is_empty() || suffix.len() >= remaining {
            break;
        }
        if let Some(at) = text.len().checked_sub(suffix.len()) {
            if suffix
                .iter()
                .zip(&text[at..])
                .all(|(&a, &b)| wupper(a) == wupper(b))
            {
                let mut end = at;
                while end != 0 && text[end - 1] == 32 {
                    end -= 1;
                }
                return (end, at);
            }
        }
        remaining -= suffix.len() + 1;
        cuts = cuts.wrapping_add(suffix.len() + 1);
    }
    (text.len(), text.len())
}

pub(super) unsafe extern "win64" fn PrettifyFileDescriptionW(target: LPWSTR, cuts: LPCWSTR) {
    let Ok(text) = checked_units(target, LIMIT) else {
        return;
    };
    if text.is_empty() || text.len() == LIMIT {
        return;
    }
    let (len, suffix) = trim_span(&text, cuts);
    if len < text.len() && accessible(target, text.len(), true) {
        // The spaces preceding the discarded suffix are also zeroed.
        for cursor in len..=suffix {
            target.add(cursor).write_unaligned(0);
        }
    }
}

unsafe fn description(path: LPCWSTR, key: LPCWSTR, cuts: LPCWSTR) -> Option<Vec<u16>> {
    let mut path = checked_units(path, LIMIT).ok()?;
    if path.is_empty() || path.len() == LIMIT {
        return None;
    }
    path.push(0);
    let mut attrs = 0;
    if super::paths::PathFileExistsAndAttributesW(path.as_ptr(), &mut attrs) == FALSE {
        return None;
    }
    let key = if key.is_null() {
        None
    } else {
        Some(String::from_utf16_lossy(&checked_units(key, 59).ok()?))
    };
    let mut value = if attrs & FILE_ATTRIBUTE_DIRECTORY == 0 {
        let guest = String::from_utf16_lossy(&path[..path.len() - 1]);
        load_version_blob(&guest)
            .and_then(|block| version_description(&block, key.as_deref()))
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    if value.is_empty() {
        PathRemoveExtensionW(path.as_mut_ptr());
        value = checked_units(PathFindFileNameW(path.as_ptr()), path.len()).ok()?;
    }
    value.truncate(trim_span(&value, cuts).0);
    Some(value)
}

unsafe fn copy_result<T: Copy + Default>(src: &[T], output: *mut T, len: *mut UINT) -> BOOL {
    if output.is_null() {
        len.write_unaligned((src.len() + 1) as UINT);
        return TRUE;
    }
    let count = (src.len() + 1).min(len.read_unaligned() as usize);
    if count > 0 {
        if !accessible(output, count, true) {
            return FALSE;
        }
        std::ptr::copy_nonoverlapping(
            src.as_ptr().cast::<u8>(),
            output.cast::<u8>(),
            (count - 1) * size_of::<T>(),
        );
        output.add(count - 1).write_unaligned(T::default());
    }
    len.write_unaligned(count as UINT);
    TRUE
}

pub(super) unsafe extern "win64" fn SHGetFileDescriptionW(
    path: LPCWSTR,
    key: LPCWSTR,
    cuts: LPCWSTR,
    output: LPWSTR,
    len: *mut UINT,
) -> BOOL {
    if !accessible(len, 1, true) {
        return FALSE;
    }
    match description(path, key, cuts) {
        Some(value) => copy_result(&value, output, len),
        None => FALSE,
    }
}

unsafe fn ansi(path: LPCSTR) -> Option<Vec<u16>> {
    if path.is_null() {
        return Some(vec![0, 0]);
    }
    let bytes = checked_units(path, LIMIT).ok()?;
    if bytes.len() == LIMIT {
        return None;
    }
    let mut wide = mb_to_wide(0, 0, &bytes).ok()?;
    if wide.len() >= 260 {
        return None;
    }
    wide.extend([0, 0]);
    Some(wide)
}

pub(super) unsafe extern "win64" fn SHGetFileDescriptionA(
    path: LPCSTR,
    key: LPCSTR,
    cuts: LPCSTR,
    output: LPSTR,
    len: *mut UINT,
) -> BOOL {
    if !accessible(len, 1, true) {
        return FALSE;
    }
    let (Some(path), Some(field), Some(cuts)) = (ansi(path), ansi(key), ansi(cuts)) else {
        return FALSE;
    };
    let field = if key.is_null() {
        null()
    } else {
        field.as_ptr()
    };
    let Some(mut wide) = description(path.as_ptr(), field, cuts.as_ptr()) else {
        return FALSE;
    };
    wide.truncate(259);
    let capacity = if output.is_null() {
        usize::MAX
    } else {
        len.read_unaligned() as usize
    };
    // Keep the ANSI result on a character boundary even for a multibyte ACP.
    loop {
        let Ok((bytes, _)) = wide_to_mb(0, 0, &wide, None) else {
            return FALSE;
        };
        if bytes.len() < capacity || wide.is_empty() {
            return copy_result(&bytes, output, len);
        }
        if wide.pop().is_some_and(|ch| (0xdc00..=0xdfff).contains(&ch))
            && wide.last().is_some_and(|ch| (0xd800..=0xdbff).contains(ch))
        {
            wide.pop();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // A self-contained VS_VERSIONINFO fixture with one translated table and
    // one English fallback. Only the VERSION parser handles the fixture.
    fn node(key: &str, value: &[u8], wide: bool, children: &[Vec<u8>]) -> Vec<u8> {
        let mut data = vec![0u8; 2];
        let count = (value.len() >> wide as usize) as u16;
        data.extend(count.to_le_bytes());
        data.extend((wide as u16).to_le_bytes());
        data.extend(to_wide_z(key).into_iter().flat_map(u16::to_le_bytes));
        data.resize(data.len().next_multiple_of(4), 0);
        data.extend(value);
        for child in children {
            data.resize(data.len().next_multiple_of(4), 0);
            data.extend(child);
        }
        let len = data.len() as u16;
        data[..2].copy_from_slice(&len.to_le_bytes());
        data
    }

    #[test]
    fn explicit_version_key_then_translation_then_english_fallback() {
        let field = |key, text| {
            let bytes: Vec<u8> = to_wide_z(text)
                .into_iter()
                .flat_map(u16::to_le_bytes)
                .collect();
            node(key, &bytes, true, &[])
        };
        let strings = node(
            "StringFileInfo",
            &[],
            true,
            &[
                node(
                    "040C04B0",
                    &[],
                    true,
                    &[field("FileDescription", "Une application")],
                ),
                node(
                    "040904E4",
                    &[],
                    true,
                    &[
                        field("FileDescription", "An app"),
                        field("ProductName", "App"),
                    ],
                ),
            ],
        );
        let var = node(
            "VarFileInfo",
            &[],
            true,
            &[node("Translation", &[0x0c, 4, 0xb0, 4], false, &[])],
        );
        let en = node(
            "VS_VERSION_INFO",
            &[],
            false,
            std::slice::from_ref(&strings),
        );
        let fr = node("VS_VERSION_INFO", &[], false, &[strings, var]);
        let read = |data: &[u8], key| {
            String::from_utf16(&version_description(data, key).unwrap()).unwrap()
        };
        assert_eq!(
            read(&fr, Some(r"\StringFileInfo\040904e4\ProductName")),
            "App"
        );
        assert_eq!(read(&fr, Some("Missing")), "Une application");
        assert_eq!(read(&en, None), "An app");
        assert!(version_description(&fr[..12], None).is_none());
    }

    #[test]
    fn only_the_final_suffix_is_removed_with_preceding_spaces() {
        unsafe {
            let mut title = to_wide_z("Editor for Editors   editor");
            let cuts = to_wide_z("Editors\0EDITOR\0");
            PrettifyFileDescriptionW(title.as_mut_ptr(), cuts.as_ptr());
            assert_eq!(
                crate::strings::from_wide(title.as_ptr()),
                "Editor for Editors"
            );
            assert_eq!(&title[18..22], &[0; 4]);
            let copy = title.clone();
            let other = to_wide_z("Editor\0");
            PrettifyFileDescriptionW(title.as_mut_ptr(), other.as_ptr());
            assert_eq!(title, copy);
        }
    }

    #[test]
    fn file_stem_size_and_truncation_are_bounded_by_the_count() {
        struct Temp(std::path::PathBuf);
        impl Drop for Temp {
            fn drop(&mut self) {
                let _ = std::fs::remove_file(self.0.join("My Tool Helper.txt"));
                let _ = std::fs::remove_dir(&self.0);
            }
        }
        let dir = std::env::temp_dir().join(format!("port-shlwapi-desc-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let dir = Temp(dir);
        let _mount = crate::path::tests::scoped_mount_for_test(r"Q:\Descriptions", &dir.0);
        let file = to_wide_z(r"Q:\Descriptions\My Tool Helper.txt");
        let suffix = to_wide_z("Helper\0");
        let mut count = 0x9999;
        let mut target = [0xabu8; 10];
        let output = target.as_mut_ptr().wrapping_add(1).cast();
        unsafe {
            let get =
                |out, n| SHGetFileDescriptionW(file.as_ptr(), null(), suffix.as_ptr(), out, n);
            assert_eq!(get(output, &mut count), FALSE);
            assert_eq!(target, [0xab; 10]);
            assert_eq!(count, 0x9999);
            std::fs::write(dir.0.join("My Tool Helper.txt"), b"text").unwrap();
            assert_eq!(get(null_mut(), &mut count), TRUE);
            assert_eq!(count, 8);
            count = 4;
            assert_eq!(get(output, &mut count), TRUE);
            assert_eq!(count, 4);
            assert_eq!(crate::strings::from_wide(output), "My ");
            assert_eq!([target[0], target[9]], [0xab; 2]);
            let mut dest = [0xabu8; 10];
            count = 9;
            assert_eq!(
                SHGetFileDescriptionA(
                    b"Q:\\Descriptions\\My Tool Helper.txt\0".as_ptr(),
                    null(),
                    b"Helper\0".as_ptr(),
                    dest.as_mut_ptr(),
                    &mut count
                ),
                TRUE
            );
            assert_eq!(count, 8);
            assert_eq!(&dest[..8], b"My Tool\0");
            assert_eq!(dest[9], 0xab);
        }
    }
}
