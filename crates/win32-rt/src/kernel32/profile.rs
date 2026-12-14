//! File-backed profile APIs. Adapted from Wine 12.0-rc2,
//! dlls/kernel32/profile.c and dlls/kernel32/tests/profile.c.
//! Copyright 1993 Miguel de Icaza, 1996 Alexandre Julliard,
//! 2003 Stefan Leichter. SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! Read fresh on each call and write through under a process-local lock.
//! Database-backed IniFileMapping redirections aren't implemented here.
//! Keep all file operations in the guest VFS, including write exclusions.

use super::{file, sysinfo};
use crate::{handles, ntdll, strings, teb, types::*};
use std::{ptr, sync::Mutex};

static PROFILE_LOCK: Mutex<()> = Mutex::new(());

fn space(c: char) -> bool {
    matches!(c, '\t'..='\r' | '\x1a' | ' ')
}

fn same(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b) || a.to_lowercase() == b.to_lowercase()
}

fn unquote(value: &str) -> &str {
    if value.len() >= 2
        && matches!(value.as_bytes()[0], b'\'' | b'"')
        && value.as_bytes().first() == value.as_bytes().last()
    {
        &value[1..value.len() - 1]
    } else {
        value
    }
}

// Unmarked INI files use the runtime ACP (UTF-8). Preserve any explicit
// marker on rewrite. Never silently rewrite malformed source bytes as U+FFFD.
#[derive(Default, PartialEq, Eq, Clone, Copy)]
enum Encoding {
    #[default]
    Ansi,
    Utf8,
    Utf16Le,
    Utf16Be,
}

#[derive(Default)]
struct Profile {
    encoding: Encoding,
    sections: Vec<Section>,
}

#[derive(Default)]
struct Section {
    name: String,
    // A bare line differs from an entry with a present but empty value.
    // Preserve duplicate keys and the order used for section enumeration.
    entries: Vec<(String, Option<String>)>,
}

impl Profile {
    fn decode(bytes: &[u8]) -> Result<Self, u32> {
        let (encoding, text) =
            if bytes.starts_with(&[0xff, 0xfe]) || bytes.starts_with(&[0xfe, 0xff]) {
                let le = bytes[0] == 0xff;
                if bytes.len() % 2 != 0 {
                    return Err(err::ERROR_INVALID_DATA);
                }
                let units = bytes[2..]
                    .chunks_exact(2)
                    .map(|c| {
                        if le {
                            u16::from_le_bytes([c[0], c[1]])
                        } else {
                            u16::from_be_bytes([c[0], c[1]])
                        }
                    })
                    .collect::<Vec<_>>();
                (
                    if le {
                        Encoding::Utf16Le
                    } else {
                        Encoding::Utf16Be
                    },
                    String::from_utf16(&units).map_err(|_| err::ERROR_INVALID_DATA)?,
                )
            } else {
                let (encoding, bytes) = match bytes.strip_prefix(&[0xef, 0xbb, 0xbf]) {
                    Some(s) => (Encoding::Utf8, s),
                    None => (Encoding::Ansi, bytes),
                };
                (
                    encoding,
                    std::str::from_utf8(bytes)
                        .map_err(|_| err::ERROR_INVALID_DATA)?
                        .to_owned(),
                )
            };
        let mut sections = vec![Section::default()];
        // Some callers write the C string's terminating NUL to disk too.
        let text = text.trim_end_matches('\0');
        if text.contains('\0') {
            return Err(err::ERROR_INVALID_DATA);
        }
        for line in text.split(['\r', '\n']) {
            let line = line.trim_matches(space);
            if line.is_empty() {
                continue;
            }
            if let Some((name, _)) = line.strip_prefix('[').and_then(|s| s.rsplit_once(']')) {
                sections.push(Section {
                    name: name.trim_matches(space).to_owned(),
                    entries: vec![],
                });
                continue;
            }
            let (name, value) = match line.split_once('=') {
                Some((k, v)) => (
                    k.trim_end_matches(space),
                    Some(v.trim_start_matches(space).to_owned()),
                ),
                None => (line, None),
            };
            sections
                .last_mut()
                .unwrap()
                .entries
                .push((name.to_owned(), value));
        }
        Ok(Self { encoding, sections })
    }

    fn encode(&self) -> Vec<u8> {
        let mut text = String::new();
        for section in &self.sections {
            if !section.name.is_empty() {
                text.push('[');
                text.push_str(&section.name);
                text.push_str("]\r\n");
            }
            for (key, value) in &section.entries {
                text.push_str(key);
                if let Some(v) = value {
                    text.push('=');
                    text.push_str(v);
                }
                text.push_str("\r\n");
            }
        }
        match self.encoding {
            Encoding::Ansi => text.into_bytes(),
            Encoding::Utf8 => [b"\xef\xbb\xbf".as_slice(), text.as_bytes()].concat(),
            Encoding::Utf16Le => std::iter::once(0xfeffu16)
                .chain(text.encode_utf16())
                .flat_map(u16::to_le_bytes)
                .collect(),
            Encoding::Utf16Be => std::iter::once(0xfeffu16)
                .chain(text.encode_utf16())
                .flat_map(u16::to_be_bytes)
                .collect(),
        }
    }

    fn find(&self, name: &str) -> Option<usize> {
        self.sections
            .iter()
            .position(|s| same(&s.name, name.trim_matches(space)))
    }

    fn section_mut(&mut self, name: &str) -> &mut Section {
        let i = self.find(name).unwrap_or_else(|| {
            self.sections.push(Section {
                name: name.trim_matches(space).to_owned(),
                entries: vec![],
            });
            self.sections.len() - 1
        });
        &mut self.sections[i]
    }

    fn value(&self, name: &str, key: &str) -> Option<&str> {
        self.sections[self.find(name)?]
            .entries
            .iter()
            .find(|(k, _)| same(k, key.trim_matches(space)))?
            .1
            .as_deref()
    }

    fn list(&self, name: Option<&str>, values: bool) -> String {
        let mut out = String::new();
        if let Some(name) = name {
            if let Some(i) = self.find(name) {
                for (key, value) in &self.sections[i].entries {
                    if key.starts_with(';') || (!values && value.is_none()) {
                        continue;
                    }
                    out.push_str(key);
                    if let (true, Some(v)) = (values, value) {
                        out.push('=');
                        out.push_str(v);
                    }
                    out.push('\0');
                }
            }
        } else {
            for section in &self.sections {
                if !section.name.is_empty() {
                    out.push_str(&section.name);
                    out.push('\0');
                }
            }
        }
        out
    }

    fn remove(&mut self, section: &str) -> bool {
        if let Some(i) = self.find(section) {
            self.sections.remove(i);
            true
        } else {
            false
        }
    }

    fn set(&mut self, section: &str, key: Option<&str>, value: Option<&str>) -> bool {
        let Some(key) = key else {
            return self.remove(section);
        };
        let key = key.trim_matches(space);
        let index = self.find(section).and_then(|i| {
            self.sections[i]
                .entries
                .iter()
                .position(|(k, _)| same(k, key))
                .map(|j| (i, j))
        });
        match (index, value) {
            (Some((i, j)), None) => {
                self.sections[i].entries.remove(j);
            }
            (None, None) => return false,
            (Some((i, j)), Some(v)) => {
                let v = v.trim_start_matches(space);
                let slot = &mut self.sections[i].entries[j].1;
                if slot.as_deref() == Some(v) {
                    return false;
                }
                *slot = Some(v.to_owned());
            }
            (None, Some(v)) => self
                .section_mut(section)
                .entries
                .push((key.to_owned(), Some(v.trim_start_matches(space).to_owned()))),
        }
        true
    }
}

/// Parse a caller's pinned snapshot with the same section rules as the
/// profile APIs, without re-opening the path. Each entry includes its
/// terminator. The final extra NUL belongs to the public multi-string API.
pub(crate) fn section_from_bytes(bytes: &[u8], section: &str) -> Result<String, u32> {
    Ok(Profile::decode(bytes)?.list(Some(section), true))
}

struct IniHandle(HANDLE);

impl Drop for IniHandle {
    fn drop(&mut self) {
        handles::close(self.0);
    }
}

impl IniHandle {
    fn open(filename: Option<&str>, write: bool, create: bool) -> Result<Self, u32> {
        let name = filename.unwrap_or("win.ini");
        if name.is_empty()
            || crate::path::device_name(name).is_some()
            || file::normalize_pipe_name(name).is_some()
        {
            return Err(err::ERROR_ACCESS_DENIED);
        }
        let path = if name.contains(['\\', '/', ':']) {
            name.to_string()
        } else {
            format!("{}\\{}", sysinfo::WINDOWS_DIR, name)
        };
        const READ: u32 = 0x8000_0000;
        const WRITE: u32 = 0x4000_0000;
        const OPEN_EXISTING: u32 = 3;
        const CREATE_NEW: u32 = 1;
        let access = if write { READ | WRITE } else { READ };
        let disposition = if create { CREATE_NEW } else { OPEN_EXISTING };
        let file = Self(file::create_file(
            &path,
            access,
            disposition,
            file::FILE_ATTRIBUTE_NORMAL,
        )?);
        if !file::get_file(file.0).is_some_and(|f| f.kind == file::FileKind::Disk) {
            return Err(err::ERROR_ACCESS_DENIED);
        }
        Ok(file)
    }

    fn load(&self) -> Result<Profile, u32> {
        let mut size = 0i64;
        if unsafe { file::GetFileSizeEx(self.0, &mut size) } == FALSE {
            return Err(teb::last_error());
        }
        if !(0..=i32::MAX as i64).contains(&size) {
            return Err(err::ERROR_NOT_ENOUGH_MEMORY);
        }
        let mut bytes = Vec::<u8>::new();
        let mut buf = [0u8; 8192];
        while bytes.len() < size as usize {
            let count = (size as usize - bytes.len()).min(buf.len()) as u32;
            let mut got = 0u32;
            if unsafe {
                file::ReadFile(
                    self.0,
                    buf.as_mut_ptr().cast(),
                    count,
                    &mut got,
                    ptr::null_mut(),
                )
            } == FALSE
            {
                return Err(teb::last_error());
            }
            if got == 0 || got > count {
                return Err(err::ERROR_GEN_FAILURE);
            }
            bytes
                .try_reserve(got as usize)
                .map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
            bytes.extend_from_slice(&buf[..got as usize]);
        }
        Profile::decode(&bytes)
    }

    fn store(&self, bytes: &[u8]) -> Result<(), u32> {
        unsafe {
            if file::SetFilePointerEx(self.0, 0, ptr::null_mut(), 0) == FALSE {
                return Err(teb::last_error());
            }
            let mut left = bytes;
            while !left.is_empty() {
                let count = left.len().min(i32::MAX as usize) as u32;
                let mut done = 0u32;
                if file::WriteFile(
                    self.0,
                    left.as_ptr().cast(),
                    count,
                    &mut done,
                    ptr::null_mut(),
                ) == FALSE
                {
                    return Err(teb::last_error());
                }
                if done == 0 || done > count {
                    return Err(err::ERROR_GEN_FAILURE);
                }
                left = &left[done as usize..];
            }
            if file::SetEndOfFile(self.0) == FALSE {
                return Err(teb::last_error());
            }
        }
        Ok(())
    }
}

fn read_profile(filename: Option<&str>) -> Profile {
    let _lock = crate::thread::defer_lock(&PROFILE_LOCK);
    IniHandle::open(filename, false, false)
        .and_then(|f| f.load())
        .unwrap_or_else(|e| {
            teb::set_last_error(e);
            Profile::default()
        })
}

fn update_profile(filename: Option<&str>, edit: impl FnOnce(&mut Profile) -> bool) -> BOOL {
    let _lock = crate::thread::defer_lock(&PROFILE_LOCK);
    let update = || -> Result<(), u32> {
        let (file, mut profile) = match IniHandle::open(filename, true, false) {
            Ok(f) => {
                let profile = f.load()?;
                (Some(f), profile)
            }
            Err(err::ERROR_FILE_NOT_FOUND) => (None, Profile::default()),
            Err(e) => return Err(e),
        };
        if !edit(&mut profile) {
            return Ok(());
        }
        let bytes = profile.encode();
        let file = match file {
            Some(file) => file,
            None => IniHandle::open(filename, true, true)?,
        };
        file.store(&bytes)
    };
    match update() {
        Ok(()) => TRUE,
        Err(e) => {
            teb::set_last_error(e);
            FALSE
        }
    }
}

// Preserve byte counts for ANSI functions and code-unit counts for WCHAR.
// Both guest inputs and output buffers may begin at odd addresses.
trait Unit: Copy + PartialEq + Default {
    unsafe fn read(p: *const Self) -> Option<String>;
    fn encode(text: &str) -> Vec<Self>;
}
impl Unit for u8 {
    unsafe fn read(p: *const Self) -> Option<String> {
        strings::from_ansi_opt(p)
    }
    fn encode(text: &str) -> Vec<Self> {
        text.as_bytes().to_vec()
    }
}
impl Unit for u16 {
    unsafe fn read(p: *const Self) -> Option<String> {
        strings::from_wide_opt(p)
    }
    fn encode(text: &str) -> Vec<Self> {
        strings::to_wide(text)
    }
}

unsafe fn output<U: Unit>(out: *mut U, cap: u32, text: &str, multi: bool) -> u32 {
    if out.is_null() || cap == 0 {
        return 0;
    }
    let cap = cap as usize;
    let units = U::encode(text);
    // Each item in a list includes its own NUL, but the final terminator
    // isn't counted. Windows treats an exact fit as a clipped list too.
    let clipped = multi && units.len() >= cap.saturating_sub(1);
    let n = if clipped {
        cap.saturating_sub(2)
    } else {
        units.len().min(cap - 1)
    };
    if n > 0 {
        ptr::copy_nonoverlapping(
            units.as_ptr().cast::<u8>(),
            out.cast::<u8>(),
            n * std::mem::size_of::<U>(),
        );
    }
    out.add(n).write_unaligned(U::default());
    if clipped && n + 1 < cap {
        out.add(n + 1).write_unaligned(U::default());
    }
    n as u32
}

unsafe fn get_string<U: Unit>(
    section: *const U,
    entry: *const U,
    default: *const U,
    out: *mut U,
    cap: u32,
    filename: *const U,
) -> u32 {
    if out.is_null() || cap == 0 {
        return 0;
    }
    let profile = read_profile(U::read(filename).as_deref());
    let Some(section) = U::read(section) else {
        return output(out, cap, &profile.list(None, false), true);
    };
    let Some(key) = U::read(entry) else {
        let names = profile.list(Some(&section), false);
        if names.is_empty() {
            return output(
                out,
                cap,
                unquote(&U::read(default).unwrap_or_default()),
                false,
            );
        }
        return output(out, cap, &names, true);
    };
    if let Some(value) = profile.value(&section, &key) {
        return output(out, cap, unquote(value), false);
    }
    let fallback = U::read(default).unwrap_or_default();
    let def = fallback.trim_end_matches(' ');
    let def = if def.is_empty() && !fallback.is_empty() {
        " "
    } else {
        def
    };
    output(out, cap, unquote(def), false)
}

unsafe fn get_section<U: Unit>(
    section: *const U,
    out: *mut U,
    cap: u32,
    filename: *const U,
) -> u32 {
    if section.is_null() || out.is_null() {
        teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    if cap == 0 {
        return 0;
    }
    let profile = read_profile(U::read(filename).as_deref());
    let entries = profile.list(U::read(section).as_deref(), true);
    if entries.is_empty() && cap > 1 {
        out.add(1).write_unaligned(U::default());
    }
    output(out, cap, &entries, true)
}

unsafe fn get_int<U: Unit>(
    section: *const U,
    entry: *const U,
    default: i32,
    filename: *const U,
) -> u32 {
    let mut buf = [U::default(); 30];
    if get_string(section, entry, ptr::null(), buf.as_mut_ptr(), 30, filename) == 0 {
        return default as u32;
    }
    let text = U::read(buf.as_ptr()).unwrap_or_default();
    if text.is_empty() {
        return default as u32;
    }
    let mut wide = strings::to_wide_z(&text);
    let value = ntdll::UNICODE_STRING {
        len: ((wide.len() - 1) * 2) as u16,
        max: (wide.len() * 2) as u16,
        buf: wide.as_mut_ptr(),
    };
    let mut result = 0u32;
    ntdll::RtlUnicodeStringToInteger(&value, 0, &mut result);
    result
}

unsafe fn write_string<U: Unit>(
    section: *const U,
    entry: *const U,
    value: Option<String>,
    filename: *const U,
) -> BOOL {
    let Some(section) = U::read(section) else {
        // NULL/NULL/NULL requests a cache flush. Writes are already synchronous.
        if !entry.is_null() || value.is_some() {
            teb::set_last_error(err::ERROR_FILE_NOT_FOUND);
        }
        return FALSE;
    };
    let entry = U::read(entry);
    update_profile(U::read(filename).as_deref(), |p| {
        p.set(&section, entry.as_deref(), value.as_deref())
    })
}

unsafe fn write_section<U: Unit>(
    section: *const U,
    mut lines: *const U,
    filename: *const U,
) -> BOOL {
    let Some(section) = U::read(section) else {
        if !lines.is_null() {
            teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        }
        return FALSE;
    };
    let filename = U::read(filename);
    if lines.is_null() {
        return update_profile(filename.as_deref(), |p| p.remove(&section));
    }
    let mut entries = Vec::new();
    while lines.read_unaligned() != U::default() {
        let line = U::read(lines).unwrap();
        if let Some((key, value)) = line.split_once('=') {
            entries.push((
                key.trim_matches(space).to_owned(),
                Some(value.trim_start_matches(space).to_owned()),
            ));
        }
        while lines.read_unaligned() != U::default() {
            lines = lines.add(1);
        }
        lines = lines.add(1);
    }
    update_profile(filename.as_deref(), |p| {
        if entries.is_empty() && p.find(&section).is_none() {
            return false;
        }
        p.section_mut(&section).entries = entries;
        true
    })
}

unsafe fn write_struct<U: Unit>(
    section: *const U,
    entry: *const U,
    data: LPCVOID,
    len: u32,
    filename: *const U,
) -> BOOL {
    if data.is_null() {
        return write_string(section, entry, None, filename);
    }
    let Some(cap) = len.checked_mul(2).and_then(|n| n.checked_add(3)) else {
        teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    let mut encoded = String::new();
    if encoded.try_reserve_exact(cap as usize).is_err() {
        teb::set_last_error(err::ERROR_NOT_ENOUGH_MEMORY);
        return FALSE;
    }
    let bytes = std::slice::from_raw_parts(data.cast::<u8>(), len as usize);
    let sum = bytes.iter().fold(0u8, |sum, b| sum.wrapping_add(*b));
    const HEX: &[u8] = b"0123456789ABCDEF";
    for b in bytes.iter().copied().chain(std::iter::once(sum)) {
        encoded.push(HEX[(b >> 4) as usize] as char);
        encoded.push(HEX[(b & 15) as usize] as char);
    }
    write_string(section, entry, Some(encoded), filename)
}

unsafe fn get_struct<U: Unit>(
    section: *const U,
    entry: *const U,
    data: LPVOID,
    len: u32,
    filename: *const U,
) -> BOOL {
    let (Some(section), Some(entry)) = (U::read(section), U::read(entry)) else {
        return FALSE;
    };
    if data.is_null() && len != 0 {
        teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let profile = read_profile(U::read(filename).as_deref());
    let Some(encoded) = profile.value(&section, &entry).map(unquote) else {
        return FALSE;
    };
    if encoded.len() != 2 * (len as usize + 1) {
        return FALSE;
    }
    let mut sum = 0u8;
    for (i, pair) in encoded.as_bytes().chunks_exact(2).enumerate() {
        let (Some(hi), Some(lo)) = (
            (pair[0] as char).to_digit(16),
            (pair[1] as char).to_digit(16),
        ) else {
            return FALSE;
        };
        let b = ((hi << 4) | lo) as u8;
        if i == len as usize {
            return (b == sum) as BOOL;
        }
        data.cast::<u8>().add(i).write(b);
        sum = sum.wrapping_add(b);
    }
    FALSE
}

pub unsafe extern "win64" fn GetPrivateProfileStringA(
    section: LPCSTR,
    entry: LPCSTR,
    default: LPCSTR,
    out: LPSTR,
    cap: u32,
    filename: LPCSTR,
) -> u32 {
    get_string(section, entry, default, out, cap, filename)
}
pub unsafe extern "win64" fn GetProfileStringA(
    section: LPCSTR,
    entry: LPCSTR,
    default: LPCSTR,
    out: LPSTR,
    cap: u32,
) -> u32 {
    get_string(section, entry, default, out, cap, ptr::null())
}
pub unsafe extern "win64" fn GetPrivateProfileSectionA(
    section: LPCSTR,
    out: LPSTR,
    cap: u32,
    filename: LPCSTR,
) -> u32 {
    get_section(section, out, cap, filename)
}
pub unsafe extern "win64" fn GetProfileSectionA(section: LPCSTR, out: LPSTR, cap: u32) -> u32 {
    get_section(section, out, cap, ptr::null())
}
pub unsafe extern "win64" fn GetPrivateProfileSectionNamesA(
    out: LPSTR,
    cap: u32,
    filename: LPCSTR,
) -> u32 {
    get_string(ptr::null(), ptr::null(), ptr::null(), out, cap, filename)
}
pub unsafe extern "win64" fn GetPrivateProfileIntA(
    section: LPCSTR,
    entry: LPCSTR,
    default: i32,
    filename: LPCSTR,
) -> u32 {
    get_int(section, entry, default, filename)
}
pub unsafe extern "win64" fn GetProfileIntA(section: LPCSTR, entry: LPCSTR, default: i32) -> u32 {
    get_int(section, entry, default, ptr::null())
}
pub unsafe extern "win64" fn WritePrivateProfileStringA(
    section: LPCSTR,
    entry: LPCSTR,
    value: LPCSTR,
    filename: LPCSTR,
) -> BOOL {
    write_string(section, entry, u8::read(value), filename)
}
pub unsafe extern "win64" fn WriteProfileStringA(
    section: LPCSTR,
    entry: LPCSTR,
    value: LPCSTR,
) -> BOOL {
    write_string(section, entry, u8::read(value), ptr::null())
}
pub unsafe extern "win64" fn WritePrivateProfileSectionA(
    section: LPCSTR,
    lines: LPCSTR,
    filename: LPCSTR,
) -> BOOL {
    write_section(section, lines, filename)
}
pub unsafe extern "win64" fn WriteProfileSectionA(section: LPCSTR, lines: LPCSTR) -> BOOL {
    write_section(section, lines, ptr::null())
}
pub unsafe extern "win64" fn WritePrivateProfileStructA(
    section: LPCSTR,
    entry: LPCSTR,
    data: LPCVOID,
    len: u32,
    filename: LPCSTR,
) -> BOOL {
    write_struct(section, entry, data, len, filename)
}
pub unsafe extern "win64" fn GetPrivateProfileStructA(
    section: LPCSTR,
    entry: LPCSTR,
    data: LPVOID,
    len: u32,
    filename: LPCSTR,
) -> BOOL {
    get_struct(section, entry, data, len, filename)
}

pub unsafe extern "win64" fn GetPrivateProfileStringW(
    section: LPCWSTR,
    entry: LPCWSTR,
    default: LPCWSTR,
    out: LPWSTR,
    cap: u32,
    filename: LPCWSTR,
) -> u32 {
    get_string(section, entry, default, out, cap, filename)
}
pub unsafe extern "win64" fn GetProfileStringW(
    section: LPCWSTR,
    entry: LPCWSTR,
    default: LPCWSTR,
    out: LPWSTR,
    cap: u32,
) -> u32 {
    get_string(section, entry, default, out, cap, ptr::null())
}
pub unsafe extern "win64" fn GetPrivateProfileSectionW(
    section: LPCWSTR,
    out: LPWSTR,
    cap: u32,
    filename: LPCWSTR,
) -> u32 {
    get_section(section, out, cap, filename)
}
pub unsafe extern "win64" fn GetProfileSectionW(section: LPCWSTR, out: LPWSTR, cap: u32) -> u32 {
    get_section(section, out, cap, ptr::null())
}
pub unsafe extern "win64" fn GetPrivateProfileSectionNamesW(
    out: LPWSTR,
    cap: u32,
    filename: LPCWSTR,
) -> u32 {
    get_string(ptr::null(), ptr::null(), ptr::null(), out, cap, filename)
}
pub unsafe extern "win64" fn GetPrivateProfileIntW(
    section: LPCWSTR,
    entry: LPCWSTR,
    default: i32,
    filename: LPCWSTR,
) -> u32 {
    get_int(section, entry, default, filename)
}
pub unsafe extern "win64" fn GetProfileIntW(section: LPCWSTR, entry: LPCWSTR, default: i32) -> u32 {
    get_int(section, entry, default, ptr::null())
}
pub unsafe extern "win64" fn WritePrivateProfileStringW(
    section: LPCWSTR,
    entry: LPCWSTR,
    value: LPCWSTR,
    filename: LPCWSTR,
) -> BOOL {
    write_string(section, entry, u16::read(value), filename)
}
pub unsafe extern "win64" fn WriteProfileStringW(
    section: LPCWSTR,
    entry: LPCWSTR,
    value: LPCWSTR,
) -> BOOL {
    write_string(section, entry, u16::read(value), ptr::null())
}
pub unsafe extern "win64" fn WritePrivateProfileSectionW(
    section: LPCWSTR,
    lines: LPCWSTR,
    filename: LPCWSTR,
) -> BOOL {
    write_section(section, lines, filename)
}
pub unsafe extern "win64" fn WriteProfileSectionW(section: LPCWSTR, lines: LPCWSTR) -> BOOL {
    write_section(section, lines, ptr::null())
}
pub unsafe extern "win64" fn WritePrivateProfileStructW(
    section: LPCWSTR,
    entry: LPCWSTR,
    data: LPCVOID,
    len: u32,
    filename: LPCWSTR,
) -> BOOL {
    write_struct(section, entry, data, len, filename)
}
pub unsafe extern "win64" fn GetPrivateProfileStructW(
    section: LPCWSTR,
    entry: LPCWSTR,
    data: LPVOID,
    len: u32,
    filename: LPCWSTR,
) -> BOOL {
    get_struct(section, entry, data, len, filename)
}

/// Historical winbasep.h and dllini.c. The count includes one list terminator
/// even if no triples fit, in which case the buffer is not touched.
pub unsafe extern "win64" fn QueryWin31IniFilesMappedToRegistry(
    flags: DWORD, buffer: LPWSTR, capacity: DWORD, used: *mut DWORD,
) -> BOOL {
    use super::guest;
    if !guest::writable(used, 4) {
        return guest::fail(err::ERROR_NOACCESS);
    }
    let mut units = crate::advapi32::win31_ini_mappings(flags, capacity as usize);
    let count = units.len() as u32 + 1;
    if !units.is_empty() {
        units.push(0);
        let bytes = std::slice::from_raw_parts(units.as_ptr().cast::<u8>(), units.len() * 2);
        if let Err(code) = guest::write(buffer, bytes) {
            return guest::fail(code);
        }
    }
    match guest::write(used, &count.to_le_bytes()) {
        Ok(()) => TRUE,
        Err(code) => guest::fail(code),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ini_import_query_keeps_whole_triples_and_filters_scope() {
        use crate::advapi32::*;
        unsafe {
            let path = strings::to_wide_z(r"Software\Microsoft\Windows NT\CurrentVersion\IniFileMapping\Odd.ini");
            let mut key = ptr::null_mut();
            let root = 0x80000002usize as HANDLE;
            assert_eq!(RegCreateKeyExW(root, path.as_ptr(), 0, ptr::null_mut(), 0, 0xf003f,
                ptr::null_mut(), &mut key, ptr::null_mut()), 0);
            for (app, target) in [("Map", "!#usr:Data"), ("Skip", "USR:Other"), ("Bad", "#SYS:\\Bad")] {
                let data = strings::to_wide_z(target);
                assert_eq!(RegSetValueExW(key, strings::to_wide_z(app).as_ptr(), 0, 1,
                    data.as_ptr().cast(), (data.len() * 2) as u32), 0);
            }
            let expected: Vec<u16> = "Odd.ini\0Map\0\0\0".encode_utf16().collect();
            let mut bytes = [0xabu8; 64];
            let out = bytes.as_mut_ptr().add(1).cast();
            let mut used = 0;
            let cap = expected.len() as u32;
            for (flags, size) in [(1, 30), (2, cap), (0, 30)] {
                assert_eq!(QueryWin31IniFilesMappedToRegistry(flags, out, size, &mut used), TRUE);
                assert_eq!(used, 1);
                assert_eq!(bytes, [0xab; 64]);
            }
            assert_eq!(QueryWin31IniFilesMappedToRegistry(2, out, cap + 1, &mut used), TRUE);
            assert_eq!(used, cap);
            assert_eq!(bytes[0], 0xab);
            assert_eq!(bytes[1 + expected.len() * 2], 0xab);
            for (i, unit) in expected.into_iter().enumerate() {
                assert_eq!(out.add(i).read_unaligned(), unit);
            }
            assert_eq!(RegCloseKey(key), 0);
            assert_eq!(RegDeleteTreeW(root, path.as_ptr()), 0);
        }
    }

    #[test]
    fn snapshot_sections_preserve_entries_and_reject_damaged_input() {
        let text = "[other]\r\na=b\r\n[ .ShellClassInfo ]\n;note\nIconFile = 図.ico\nIconIndex=0\n";
        let bytes: Vec<u8> = std::iter::once(0xfeffu16)
            .chain(text.encode_utf16())
            .flat_map(u16::to_le_bytes)
            .collect();
        for data in [bytes.as_slice(), text.as_bytes()] {
            assert_eq!(
                section_from_bytes(data, ".shellclassinfo").unwrap(),
                "IconFile=図.ico\0IconIndex=0\0",
            );
            assert!(section_from_bytes(data, "absent").unwrap().is_empty());
        }
        for malformed in [&bytes[..bytes.len() - 1], b"[x]\nA=\0B\n", &[0xff, 0xfe, 0, 0xd8]] {
            assert_eq!(section_from_bytes(malformed, "x"), Err(err::ERROR_INVALID_DATA));
        }
    }

    #[test]
    fn ordered_keys_comments_bom_and_case() {
        let text = "[s]\n a = \"hello\" \r\n;ignore=1\r\nbare\r\nA=two\r\n[Second]\r\nC=á";
        for enc in [
            Encoding::Ansi,
            Encoding::Utf8,
            Encoding::Utf16Le,
            Encoding::Utf16Be,
        ] {
            let mut profile = Profile::decode(text.as_bytes()).unwrap();
            profile.encoding = enc;
            let file = profile.encode();
            let read = Profile::decode(&file).unwrap();
            assert!(read.encoding == enc);
            assert_eq!(read.value(" S ", " a "), Some("\"hello\""));
            assert_eq!(read.list(None, false), "s\0Second\0");
            assert_eq!(read.list(Some("S"), false), "a\0A\0");
            assert_eq!(read.list(Some("s"), true), "a=\"hello\"\0bare\0A=two\0");
            assert_eq!(read.value("Second", "C"), Some("á"));
        }
    }

    #[test]
    fn odd_address_and_multisz_termination() {
        unsafe {
            let mut storage = [0xccu8; 20];
            let out = storage.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(output(out, 0, "abcd\0", true), 0);
            assert_eq!(storage, [0xcc; 20]);
            assert_eq!(output(out, 1, "abcd\0", true), 0);
            assert_eq!(&storage[..4], &[0xcc, 0, 0, 0xcc]);
            assert_eq!(output(out, 4, "abcd\0", true), 2);
            assert_eq!(&storage[..10], &[0xcc, b'a', 0, b'b', 0, 0, 0, 0, 0, 0xcc]);
            assert_eq!(output(out, 4, "abcd", false), 3);
            assert_eq!(strings::from_wide(out), "abc");
            assert_eq!(
                GetPrivateProfileSectionW(ptr::null(), out, 4, ptr::null()),
                0
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
        }
        let mut names = [0xccu8; 30];
        for (cap, expected) in [(29, 27), (28, 26), (27, 25)] {
            names.fill(0xcc);
            let n = unsafe {
                output(
                    names.as_mut_ptr(),
                    cap,
                    "section1\0section2\0section3\0",
                    true,
                )
            };
            assert_eq!(n, expected);
            let end = (cap as usize).min(28);
            assert_eq!(&names[end - 2..end], &[0, 0]);
            assert_eq!(names[end], 0xcc);
        }
    }

    #[test]
    fn unmapped_unc_paths_never_fall_back_to_local_files_or_devices() {
        let dir = std::env::temp_dir().join(format!("port-unc-sentinel-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("test.ini");
        std::fs::write(&file, b"[test]\r\nitem=local\r\n").unwrap();
        let drive = crate::path::cwd().chars().next().unwrap_or('C');
        let local = format!(r"{drive}:\port-unmapped-profile\share");
        let _guard = crate::path::tests::scoped_mount_for_test(&local, &dir);
        for name in [
            r"\\port-unmapped-profile\share\test.ini",
            r"\\?\UNC\port-unmapped-profile\share\test.ini",
            "//port-unmapped-profile/share/test.ini",
        ] {
            assert_eq!(file::host_path(name), Err(53));
            assert_eq!(IniHandle::open(Some(name), true, false).err(), Some(53));
            let mut encoded = name.as_bytes().to_vec();
            encoded.push(0);
            let mut ofs = [0u8; 137];
            unsafe {
                assert_eq!(
                    WritePrivateProfileStringA(
                        b"test\0".as_ptr(),
                        b"item\0".as_ptr(),
                        b"wrong\0".as_ptr(),
                        encoded.as_ptr()
                    ),
                    FALSE
                );
                assert_eq!(
                    file::OpenFile(encoded.as_ptr(), ofs.as_mut_ptr().add(1), 0x200),
                    -1
                );
            }
            assert_eq!(std::fs::read(&file).unwrap(), b"[test]\r\nitem=local\r\n");
        }
        for leaf in ["NUL", "CON", "CONOUT$"] {
            let name = format!(r"\\port-unmapped-profile\share\{leaf}");
            assert_eq!(file::create_file(&name, 0x8000_0000, 3, 0), Err(53));
        }
        std::fs::remove_file(file).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn profile_file_edits_and_struct_checksum() {
        let dir = std::env::temp_dir().join(format!("port-profile-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test("Q:\\win-profile", &dir);
        let name = b"Q:\\win-profile\\test.ini\0".as_ptr();
        let file = dir.join("test.ini");
        std::fs::write(&file, b"\xef\xbb\xbf[other]\r\nv=abc\r\n").unwrap();
        let s = b"game\0".as_ptr();
        let k = b"option\0".as_ptr();
        let mut buf = [0xccu8; 80];
        unsafe {
            assert_eq!(
                WritePrivateProfileStringA(s, k, b"  '-0x2a'\0".as_ptr(), name),
                TRUE
            );
            assert_eq!(GetPrivateProfileIntA(s, k, 17, name), (-42i32) as u32);
            assert_eq!(
                GetPrivateProfileStringA(s, k, ptr::null(), buf.as_mut_ptr(), 4, name),
                3
            );
            assert_eq!(&buf[..5], b"-0x\0\xcc");
            assert_eq!(
                WritePrivateProfileSectionA(s, b"x=1\0x=2\0y=abc\0\0".as_ptr(), name),
                TRUE
            );
            assert_eq!(GetPrivateProfileIntA(s, k, 17, name), 17);
            let n = GetPrivateProfileSectionA(s, buf.as_mut_ptr(), 80, name) as usize;
            assert_eq!(&buf[..=n], b"x=1\0x=2\0y=abc\0\0");
            let payload = [0xffu8, 1, 2];
            assert_eq!(
                WritePrivateProfileStructA(s, k, payload.as_ptr().cast(), 3, name),
                TRUE
            );
            assert_eq!(
                GetPrivateProfileStructA(s, k, buf.as_mut_ptr().cast(), 3, name),
                TRUE
            );
            assert_eq!(&buf[..3], &payload);
            assert_eq!(
                GetPrivateProfileStructA(s, k, buf.as_mut_ptr().cast(), 4, name),
                FALSE
            );
            assert_eq!(
                WritePrivateProfileStringA(s, k, b"FF010203\0".as_ptr(), name),
                TRUE
            );
            assert_eq!(
                GetPrivateProfileStructA(s, k, buf.as_mut_ptr().cast(), 3, name),
                FALSE
            );
            assert_eq!(
                WritePrivateProfileStringA(s, ptr::null(), ptr::null(), name),
                TRUE
            );
            assert_eq!(
                GetPrivateProfileSectionNamesA(buf.as_mut_ptr(), 80, name),
                6
            );
            assert_eq!(&buf[..7], b"other\0\0");
            assert_eq!(
                WritePrivateProfileStringA(ptr::null(), ptr::null(), ptr::null(), name),
                FALSE
            );
        }
        assert_eq!(
            std::fs::read(&file).unwrap(),
            b"\xef\xbb\xbf[other]\r\nv=abc\r\n"
        );
        std::fs::remove_file(file).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }
}
