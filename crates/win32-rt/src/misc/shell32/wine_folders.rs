//! Folder settings based on Wine 12.0-rc2 dlls/shell32/{shlfolder,folders}.c.
//! Copyright 1997 Marcus Meissner and 1998, 1999, 2002 Juergen Schmied.
//! include/shlobj.h, Copyright (C) the Wine project.
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! Use the virtual profile APIs for desktop.ini. The SDK defines separate
//! conditional and unconditional writes, and cch fields count UTF-16 units.

use super::wine_paths::{checked_host, checked_units, readable, writable};
use super::{hresult_from_win32, ERROR_FILENAME_EXCED_RANGE, MAX_PATH_CHARS};
use crate::kernel32::{file, profile};
use crate::strings::{to_wide_z, write_wide_buf};
use crate::teb::{last_error, set_last_error};
use crate::types::*;
use std::os::unix::fs::MetadataExt;
use std::ptr::{addr_of, addr_of_mut};

const FCS_READ: DWORD = 1;
const FCS_FORCEWRITE: DWORD = 2;
const FCS_WRITE: DWORD = FCS_READ | FCS_FORCEWRITE;
const FCSM_INFOTIP: DWORD = 0x04;
const FCSM_CLSID: DWORD = 0x08;
const FCSM_ICONFILE: DWORD = 0x10;
const SECTION: &str = ".ShellClassInfo";
const MAX_SECTION: usize = 32768;
const INSUFFICIENT_BUFFER: HRESULT = hresult_from_win32(err::ERROR_INSUFFICIENT_BUFFER);
const BAD_DATA: HRESULT = hresult_from_win32(err::ERROR_INVALID_DATA);
static SETTINGS_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

// ShlObj_core.h SHFOLDERCUSTOMSETTINGS, pack(8) on Win64. Read only fields
// selected by dwMask. In particular the deprecated pointers can be uninitialized.
#[repr(C)]
#[derive(Default, Copy, Clone)]
struct Settings {
    size: DWORD,
    mask: DWORD,
    view_id: *mut u8,
    web_view: LPWSTR,
    web_chars: DWORD,
    web_version: LPWSTR,
    info_tip: LPWSTR,
    info_chars: DWORD,
    clsid: *mut u8,
    flags: DWORD,
    icon_file: LPWSTR,
    icon_chars: DWORD,
    icon_index: i32,
    logo: LPWSTR,
    logo_chars: DWORD,
}

const _: () = assert!(std::mem::size_of::<Settings>() == 104);

fn last_failure() -> HRESULT {
    match last_error() {
        0 => E_FAIL,
        code => hresult_from_win32(code),
    }
}

// Microsoft Shell: How to Customize Folders with Desktop.ini. The file is
// hidden and system. An existing read-only directory marker suffices and
// must not be cleared. Let the VFS manage these attributes, never chmod
// the directory or change the caller's security descriptor.
const PROFILE_FLAGS: DWORD = file::FILE_ATTRIBUTE_HIDDEN | file::FILE_ATTRIBUTE_SYSTEM;
const FOLDER_FLAGS: DWORD = file::FILE_ATTRIBUTE_READONLY | file::FILE_ATTRIBUTE_SYSTEM;

fn attributes(path: &[u16], directory: bool) -> Result<DWORD, HRESULT> {
    let attrs = unsafe { file::GetFileAttributesW(path.as_ptr()) };
    if attrs == file::INVALID_FILE_ATTRIBUTES {
        return Err(last_failure());
    }
    if attrs & file::FILE_ATTRIBUTE_REPARSE_POINT != 0
        || (attrs & file::FILE_ATTRIBUTE_DIRECTORY != 0) != directory
        || (!directory && attrs & file::FILE_ATTRIBUTE_READONLY != 0)
    {
        return Err(hresult_from_win32(err::ERROR_ACCESS_DENIED));
    }
    Ok(attrs)
}

fn mark(path: &str, directory: bool) -> Result<(), HRESULT> {
    checked_host(path, true).map_err(hresult_from_win32)?;
    let path = to_wide_z(path);
    let old = attributes(&path, directory)?;
    if directory && old & FOLDER_FLAGS != 0 {
        return Ok(());
    }
    let flags = if directory {
        file::FILE_ATTRIBUTE_SYSTEM
    } else {
        PROFILE_FLAGS
    };
    let wanted = (old & !file::FILE_ATTRIBUTE_NORMAL) | flags;
    if wanted == old {
        return Ok(());
    }
    if unsafe { file::SetFileAttributesW(path.as_ptr(), wanted) } == FALSE {
        return Err(last_failure());
    }
    let stored = attributes(&path, directory)?;
    let mask = PROFILE_FLAGS
        | FOLDER_FLAGS
        | file::FILE_ATTRIBUTE_DIRECTORY
        | file::FILE_ATTRIBUTE_ARCHIVE;
    if (stored ^ wanted) & mask != 0 {
        return Err(hresult_from_win32(err::ERROR_NOT_SUPPORTED));
    }
    Ok(())
}

struct Section {
    entries: Vec<(String, Option<String>)>,
    units: usize,
    original: Vec<u16>,
}

impl Section {
    fn check_profile(filename: &str, write: bool) -> Result<(), HRESULT> {
        let host = checked_host(filename, write).map_err(hresult_from_win32)?;
        match host.symlink_metadata() {
            Ok(meta) if meta.is_file() => {
                if write {
                    // IniHandle::store rewrites the existing inode in place.
                    // Another hard link could be outside this guest mount.
                    if meta.nlink() != 1 {
                        return Err(hresult_from_win32(err::ERROR_ACCESS_DENIED));
                    }
                    attributes(&to_wide_z(filename), false)?;
                }
                Ok(())
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            _ => Err(hresult_from_win32(err::ERROR_ACCESS_DENIED)),
        }
    }

    fn read(filename: &str, name: &str) -> Result<Self, HRESULT> {
        Self::check_profile(filename, false)?;
        let mut buffer = vec![0u16; MAX_SECTION];
        let saved = last_error();
        set_last_error(0);
        let n = unsafe {
            profile::GetPrivateProfileSectionW(
                to_wide_z(name).as_ptr(),
                buffer.as_mut_ptr(),
                MAX_SECTION as u32,
                to_wide_z(filename).as_ptr(),
            )
        } as usize;
        let error = last_error();
        set_last_error(saved);
        if n == 0 && !matches!(error, 0 | err::ERROR_FILE_NOT_FOUND) {
            return Err(hresult_from_win32(error));
        }
        if n >= MAX_SECTION - 2 {
            return Err(INSUFFICIENT_BUFFER);
        }
        let mut section = Self::from_list(&String::from_utf16(&buffer[..n]).map_err(|_| BAD_DATA)?)?;
        buffer.truncate(n);
        section.original = buffer;
        Ok(section)
    }

    fn from_list(list: &str) -> Result<Self, HRESULT> {
        let units = list.encode_utf16().count();
        if units >= MAX_SECTION - 2 {
            return Err(INSUFFICIENT_BUFFER);
        }
        let mut entries = Vec::new();
        for line in list.split('\0').filter(|line| !line.is_empty()) {
            if let Some((key, value)) = line.split_once('=') {
                entries.push((key.to_owned(), Some(value.to_owned())));
            } else {
                entries.push((line.to_owned(), None));
            }
        }
        Ok(Self { entries, units, original: Vec::new() })
    }

    fn key_matches(left: &str, right: &str) -> bool {
        // Same comparison as kernel32::profile, including non-ASCII file names.
        left.eq_ignore_ascii_case(right) || left.to_lowercase() == right.to_lowercase()
    }

    fn entry(&self, key: &str) -> Option<(&str, Option<&str>)> {
        self.entries
            .iter()
            .find(|(k, _)| Self::key_matches(k, key))
            .map(|(key, value)| (key.as_str(), value.as_deref()))
    }

    fn value(&self, key: &str) -> Option<&str> {
        self.entry(key)?.1
    }

    fn write(
        &self,
        filename: &str,
        name: &str,
        changes: Vec<(&str, Option<String>)>,
    ) -> Result<(), HRESULT> {
        if changes.is_empty() {
            return Ok(());
        }
        // GetPrivateProfileSection counts the NUL after every key. Like
        // kernel32::profile::Profile::set, change only the first matching
        // key and retain its spelling. Later duplicates and bare lines still
        // occupy space. Check all distinct edits before writing any of them.
        let size = |key: &str, value: Option<&str>| {
            key.encode_utf16().count() + 1 + value.map_or(0, |v| v.encode_utf16().count() + 1)
        };
        let mut units = self.units;
        for (key, value) in &changes {
            let (spelling, old) = self.entry(key).map_or((*key, 0), |(k, v)| (k, size(k, v)));
            let new = value.as_deref().map_or(0, |v| size(spelling, Some(v)));
            units = units
                .checked_sub(old)
                .and_then(|n| n.checked_add(new))
                .filter(|&n| n < MAX_SECTION - 2)
                .ok_or(INSUFFICIENT_BUFFER)?;
        }
        let activating = changes.iter().any(|(_, value)| value.is_some());
        let section = to_wide_z(name);
        let wide = to_wide_z(filename);
        for (key, value) in changes {
            Self::check_profile(filename, true)?;
            let value = value.as_deref().map(to_wide_z);
            if unsafe {
                profile::WritePrivateProfileStringW(
                    section.as_ptr(),
                    to_wide_z(key).as_ptr(),
                    value.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
                    wide.as_ptr(),
                )
            } == FALSE
            {
                return Err(last_failure());
            }
            crate::misc::windows_storage::profile498::invalidate(filename);
        }
        // Each profile write has completed. A provider that cannot store
        // the attributes must not silently report a fully applied change.
        mark(filename, false).inspect_err(|hr| {
            log::warn!("desktop.ini was written but its guest attributes failed ({hr:#010x})");
        })?;
        if activating {
            let parent = filename.strip_suffix("desktop.ini").ok_or(E_INVALIDARG)?;
            let parent = crate::path::absolute(parent);
            mark(&parent, true).inspect_err(|hr| {
                log::warn!(
                    "desktop.ini was written but the guest folder marker failed ({hr:#010x})"
                );
            })?;
        }
        Ok(())
    }

    fn icon(&self) -> Result<(&str, i32), HRESULT> {
        if let Some(resource) = self.value("IconResource") {
            if let Some((file, index)) = resource.rsplit_once(',') {
                if let Ok(index) = index.trim().parse::<i32>() {
                    return Ok((unquote(file), index));
                }
            }
            // Wine writes a plain path when no index was supplied.
            Ok((unquote(resource), 0))
        } else {
            let path = self.value("IconFile").ok_or(E_FAIL)?;
            let index = self
                .value("IconIndex")
                .unwrap_or("0")
                .trim()
                .parse()
                .map_err(|_| BAD_DATA)?;
            Ok((unquote(path), index))
        }
    }
}

fn unquote(value: &str) -> &str {
    let value = value.trim();
    value
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .unwrap_or(value)
}

#[derive(Clone, Copy)]
struct Text {
    ptr: LPWSTR,
    chars: DWORD,
}

impl Text {
    unsafe fn input(self) -> Result<String, HRESULT> {
        if self.ptr.is_null() {
            return Err(E_INVALIDARG);
        }
        let limit = if self.chars == 0 {
            MAX_SECTION
        } else {
            (self.chars as usize).min(MAX_SECTION)
        };
        let units = checked_units(self.ptr, limit).map_err(hresult_from_win32)?;
        if units.len() == MAX_SECTION {
            return Err(INSUFFICIENT_BUFFER);
        }
        let value = String::from_utf16(&units).map_err(|_| BAD_DATA)?;
        // WritePrivateProfileString stores literal line-oriented values.
        if value.contains(['\r', '\n']) {
            return Err(E_INVALIDARG);
        }
        Ok(value)
    }

    fn check(self, value: &str) -> Result<(), HRESULT> {
        if self.ptr.is_null() {
            return Err(E_INVALIDARG);
        }
        let len = value.encode_utf16().count();
        if len >= self.chars as usize {
            return Err(INSUFFICIENT_BUFFER);
        }
        if !writable(self.ptr, len + 1) {
            return Err(E_POINTER);
        }
        Ok(())
    }
}

unsafe fn custom_settings(
    settings: *mut Settings,
    path: LPCWSTR,
    action: DWORD,
) -> Result<(), HRESULT> {
    if settings.is_null() || path.is_null() {
        return Err(E_FAIL);
    }
    if !readable(settings.cast::<DWORD>(), 1) {
        return Err(E_POINTER);
    }
    if addr_of!((*settings).size).read_unaligned() as usize != std::mem::size_of::<Settings>()
        || !matches!(action, FCS_READ | FCS_FORCEWRITE | FCS_WRITE)
    {
        return Err(E_INVALIDARG);
    }
    if !readable(settings, 1) {
        return Err(E_POINTER);
    }
    let mask = addr_of!((*settings).mask).read_unaligned();
    if mask == 0 {
        return Err(E_INVALIDARG);
    }
    if mask & !(FCSM_INFOTIP | FCSM_CLSID | FCSM_ICONFILE) != 0 {
        log::warn!("SHGetSetFolderCustomSettings cannot apply mask {mask:#x}");
        return Err(hresult_from_win32(err::ERROR_NOT_SUPPORTED));
    }
    let dir = super::wine_paths::path_w(path).map_err(hresult_from_win32)?;
    if dir.is_empty() {
        return Err(E_INVALIDARG);
    }
    let dir = crate::path::absolute(&dir);
    let filename = format!(r"{}\desktop.ini", dir.trim_end_matches('\\'));
    if filename.encode_utf16().count() >= MAX_PATH_CHARS {
        return Err(hresult_from_win32(ERROR_FILENAME_EXCED_RANGE));
    }
    let attrs = file::GetFileAttributesW(to_wide_z(&dir).as_ptr());
    if attrs == file::INVALID_FILE_ATTRIBUTES {
        return Err(last_failure());
    }
    if attrs & file::FILE_ATTRIBUTE_DIRECTORY == 0 {
        return Err(hresult_from_win32(267)); // ERROR_DIRECTORY
    }
    let info = (mask & FCSM_INFOTIP != 0).then(|| Text {
        ptr: addr_of!((*settings).info_tip).read_unaligned(),
        chars: addr_of!((*settings).info_chars).read_unaligned(),
    });
    let icon = (mask & FCSM_ICONFILE != 0).then(|| Text {
        ptr: addr_of!((*settings).icon_file).read_unaligned(),
        chars: addr_of!((*settings).icon_chars).read_unaligned(),
    });
    let clsid = (mask & FCSM_CLSID != 0).then(|| addr_of!((*settings).clsid).read_unaligned());
    if clsid.is_some_and(|ptr| ptr.is_null()) {
        return Err(E_INVALIDARG);
    }

    // Serialize conditional updates to one or more keys. Validate all fields
    // before returning any output or changing any existing setting.
    let _guard = crate::thread::defer_lock(&SETTINGS_LOCK);
    let existing = Section::read(&filename, SECTION)?;
    if action == FCS_READ {
        let tip = if let Some(text) = info {
            let value = existing.value("InfoTip").ok_or(E_FAIL)?;
            text.check(value)?;
            Some((text, value))
        } else {
            None
        };
        let resource = if let Some(text) = icon {
            let (name, index) = existing.icon()?;
            text.check(name)?;
            if !writable(addr_of_mut!((*settings).icon_index), 1) {
                return Err(E_POINTER);
            }
            Some((text, name, index))
        } else {
            None
        };
        if let Some(out) = clsid {
            let value = existing.value("CLSID").ok_or(E_FAIL)?;
            let guid = crate::misc::ole32::parse_guid_str(value).ok_or(BAD_DATA)?;
            if !writable(out, 16) {
                return Err(E_POINTER);
            }
            out.cast::<[u8; 16]>().write_unaligned(guid);
        }
        if let Some((text, value)) = tip {
            write_wide_buf(value, text.ptr, text.chars as usize);
        }
        if let Some((text, name, index)) = resource {
            write_wide_buf(name, text.ptr, text.chars as usize);
            addr_of_mut!((*settings).icon_index).write_unaligned(index);
        }
        drop(_guard);
        crate::misc::windows_storage::profile498::record(&filename, &existing.original);
        return Ok(());
    }

    let writable = |key| action == FCS_FORCEWRITE || existing.value(key).is_none();
    let mut changes = Vec::new();
    if let Some(text) = info.filter(|_| writable("InfoTip")) {
        changes.push(("InfoTip", text.input()?));
    }
    if let Some(id) = clsid.filter(|_| writable("CLSID")) {
        if !readable(id, 16) {
            return Err(E_POINTER);
        }
        changes.push(("CLSID", crate::misc::guid_string(id)));
    }
    if let Some(text) = icon.filter(|_| writable("IconResource") && writable("IconFile")) {
        let name = text.input()?;
        let index = addr_of!((*settings).icon_index).read_unaligned();
        let resource = if index != 0 || name.contains(',') {
            format!("{name},{index}")
        } else {
            name.clone()
        };
        changes.push(("IconResource", resource));
        // Keep existing legacy fields consistent on an explicit overwrite.
        if existing.value("IconFile").is_some() {
            changes.push(("IconFile", name));
            changes.push(("IconIndex", index.to_string()));
        }
    }
    existing.write(
        &filename,
        SECTION,
        changes
            .into_iter()
            .map(|(key, value)| (key, Some(value)))
            .collect(),
    )
}

pub unsafe extern "win64" fn SHGetSetFolderCustomSettings(
    settings: *mut u8,
    path: LPCWSTR,
    action: DWORD,
) -> HRESULT {
    match custom_settings(settings.cast(), path, action) {
        Ok(()) => S_OK,
        Err(hr) => hr,
    }
}

// Shell folders store their own indirect display string in .ShellClassInfo.
// For regular files a name in the parent's LocalizedFileNames section leaves
// the file and its parsing path untouched.
struct LocalizedEntry {
    ini: String,
    section: &'static str,
    key: String,
}

impl LocalizedEntry {
    fn locate(path: &str) -> Result<Self, HRESULT> {
        let path = path.replace('/', "\\");
        let bytes = path.as_bytes();
        if !(bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1..3] == *b":\\")
            && !crate::path::is_unc_path(&path)
        {
            return Err(E_INVALIDARG);
        }
        let path = crate::path::absolute(&path);
        let attrs = unsafe { file::GetFileAttributesW(to_wide_z(&path).as_ptr()) };
        if attrs == file::INVALID_FILE_ATTRIBUTES {
            return Err(last_failure());
        }
        let (parent, section, key) = if attrs & file::FILE_ATTRIBUTE_DIRECTORY != 0 {
            (
                path.trim_end_matches('\\'),
                SECTION,
                "LocalizedResourceName",
            )
        } else {
            let (dir, name) = path.rsplit_once('\\').ok_or(E_INVALIDARG)?;
            // Reject keys whose INI representation would alias another entry.
            if name.is_empty()
                || name.trim() != name
                || name.starts_with([';', '['])
                || name.contains(['\r', '\n', '='])
            {
                return Err(hresult_from_win32(err::ERROR_INVALID_NAME));
            }
            (dir, "LocalizedFileNames", name)
        };
        let ini = format!(r"{parent}\desktop.ini");
        if ini.encode_utf16().count() >= MAX_PATH_CHARS {
            return Err(hresult_from_win32(ERROR_FILENAME_EXCED_RANGE));
        }
        Ok(Self {
            ini,
            section,
            key: key.to_owned(),
        })
    }

    fn resource(&self) -> Result<String, HRESULT> {
        let _guard = crate::thread::defer_lock(&SETTINGS_LOCK);
        let section = Section::read(&self.ini, self.section)?;
        let value = section
            .value(&self.key)
            .ok_or(hresult_from_win32(err::ERROR_FILE_NOT_FOUND))?;
        Ok(value.to_owned())
    }

    fn update(&self, resource: Option<String>) -> Result<(), HRESULT> {
        let _guard = crate::thread::defer_lock(&SETTINGS_LOCK);
        let section = Section::read(&self.ini, self.section)?;
        if resource.is_none() && section.value(&self.key).is_none() {
            return Err(hresult_from_win32(err::ERROR_FILE_NOT_FOUND));
        }
        section.write(&self.ini, self.section, vec![(&self.key, resource)])
    }
}

/// The caller pins desktop.ini under a validated guest directory. Read the
/// same descriptor without reopening the path or disturbing its file offset.
/// Keep raw resource and class values as data for the icon resolver.
pub(super) fn folder_icon_metadata(
    profile: &std::fs::File,
) -> (Option<(String, i32)>, [Option<String>; 2]) {
    use std::os::unix::fs::FileExt;

    const MAX_BYTES: u64 = 1024 * 1024;
    let read = || {
        let _guard = crate::thread::defer_lock(&SETTINGS_LOCK);
        let before = profile.metadata().ok()?;
        if !before.is_file() || before.len() > MAX_BYTES {
            return None;
        }
        let mut bytes = vec![0; before.len() as usize];
        profile.read_exact_at(&mut bytes, 0).ok()?;
        let after = profile.metadata().ok()?;
        if before.len() != after.len()
            || before.mtime() != after.mtime()
            || before.mtime_nsec() != after.mtime_nsec()
            || before.ctime() != after.ctime()
            || before.ctime_nsec() != after.ctime_nsec()
        {
            return None;
        }
        Some(bytes)
    };
    let saved = last_error();
    let section = read()
        .and_then(|bytes| profile::section_from_bytes(&bytes, SECTION).ok())
        .and_then(|list| Section::from_list(&list).ok());
    set_last_error(saved);
    let Some(section) = section else {
        return (None, [None, None]);
    };
    // Never consult DefaultIcon when an explicit icon key is present,
    // even if its data is empty or malformed.
    if section.entry("IconResource").is_some() || section.entry("IconFile").is_some() {
        let icon = section
            .icon()
            .ok()
            .filter(|(name, _)| !name.is_empty())
            .map(|(name, index)| (name.to_owned(), index));
        (icon, [None, None])
    } else {
        let classes = ["CLSID", "CLSID2"].map(|key| section.value(key).map(str::to_owned));
        (None, classes)
    }
}

fn resource_parts(value: &str) -> Result<(&str, i32), HRESULT> {
    let (module, locator) = value
        .strip_prefix('@')
        .and_then(|s| s.rsplit_once(','))
        .ok_or(BAD_DATA)?;
    if module.is_empty() || module.starts_with('{') {
        return Err(BAD_DATA);
    }
    let number = match locator.split_once(';') {
        Some((number, suffix)) => {
            suffix
                .strip_prefix('v')
                .and_then(|s| s.parse::<u32>().ok())
                .ok_or(BAD_DATA)?;
            number
        }
        None => locator,
    };
    // Indirect strings encode a resource ID as a negative number.
    let number = number
        .trim()
        .parse::<i32>()
        .ok()
        .and_then(i32::checked_neg)
        .filter(|id| *id > 0)
        .ok_or(BAD_DATA)?;
    Ok((module, number))
}

pub unsafe extern "win64" fn SHGetLocalizedName(
    path: LPCWSTR,
    module: LPWSTR,
    chars: UINT,
    resource_id: *mut i32,
) -> HRESULT {
    if module.is_null() || resource_id.is_null() || chars == 0 {
        return E_INVALIDARG;
    }
    let result = super::wine_paths::path_w(path)
        .map_err(hresult_from_win32)
        .and_then(|path| LocalizedEntry::locate(&path)?.resource());
    let resource = match result {
        Ok(resource) => resource,
        Err(hr) => return hr,
    };
    let (name, id) = match resource_parts(&resource) {
        Ok(parts) => parts,
        Err(hr) => return hr,
    };
    if let Err(hr) = (Text { ptr: module, chars }).check(name) {
        return hr;
    }
    if !writable(resource_id, 1) {
        return E_POINTER;
    }
    write_wide_buf(name, module, chars as usize);
    resource_id.write_unaligned(id);
    S_OK
}

pub unsafe extern "win64" fn SHSetLocalizedName(
    path: LPCWSTR,
    module: LPCWSTR,
    resource_id: i32,
) -> HRESULT {
    let module = match super::wine_paths::path_w(module) {
        Ok(module) => module,
        Err(code) => return hresult_from_win32(code),
    };
    if resource_id <= 0
        || module.is_empty()
        || module.starts_with(['@', '{'])
        || module.contains(['\r', '\n'])
    {
        return E_INVALIDARG;
    }
    let resource = format!("@{module},-{resource_id}");
    match super::wine_paths::path_w(path)
        .map_err(hresult_from_win32)
        .and_then(|path| LocalizedEntry::locate(&path)?.update(Some(resource)))
    {
        Ok(()) => S_OK,
        Err(hr) => hr,
    }
}

pub unsafe extern "win64" fn SHRemoveLocalizedName(path: LPCWSTR) -> HRESULT {
    match super::wine_paths::path_w(path)
        .map_err(hresult_from_win32)
        .and_then(|path| LocalizedEntry::locate(&path)?.update(None))
    {
        Ok(()) => S_OK,
        Err(hr) => hr,
    }
}

// Only display-name callers should use this. Keep parsing names independent
// of MUI resources. SHLoadIndirectString maps the module as a data file.
pub(super) fn localized_display_name(path: &str) -> Option<String> {
    crate::try_loader()?;
    let saved = last_error();
    let resolve = || {
        let entry = LocalizedEntry::locate(path).ok()?;
        if !file::host_path(&entry.ini).ok()?.is_file() {
            return None;
        }
        let value = entry.resource().ok()?;
        resource_parts(&value).ok()?;
        let mut buffer = [0u16; MAX_PATH_CHARS];
        let result = unsafe {
            crate::misc::shlwapi::SHLoadIndirectString(
                to_wide_z(&value).as_ptr(),
                buffer.as_mut_ptr(),
                MAX_PATH_CHARS as u32,
                std::ptr::null_mut(),
            )
        };
        if result != S_OK {
            return None;
        }
        let end = buffer.iter().position(|&u| u == 0)?;
        if end == 0 || end == MAX_PATH_CHARS - 1 {
            return None;
        }
        String::from_utf16(&buffer[..end]).ok()
    };
    let result = resolve();
    set_last_error(saved);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::from_wide;
    use std::fs;
    use std::mem::{offset_of, size_of};
    use std::ptr::{null, null_mut};

    fn folder_metadata(path: &str) -> (Option<(String, i32)>, [Option<String>; 2]) {
        use std::os::unix::fs::OpenOptionsExt;
        let saved = last_error();
        let read = || {
            let entry = LocalizedEntry::locate(path).ok()?;
            if entry.section != SECTION {
                return None;
            }
            Section::check_profile(&entry.ini, false).ok()?;
            let host = checked_host(&entry.ini, false).ok()?;
            let profile = fs::File::options()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW)
                .open(host)
                .ok()?;
            Some(folder_icon_metadata(&profile))
        };
        let result = read().unwrap_or_default();
        set_last_error(saved);
        result
    }

    struct Folder {
        dir: std::path::PathBuf,
        path: Vec<u16>,
        _mount: crate::path::tests::ScopedMountGuard,
    }

    impl Folder {
        fn new() -> Self {
            let nonce = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let dir = std::env::temp_dir().join(format!("pf_fcs_{}_{nonce}", std::process::id()));
            fs::create_dir(&dir).unwrap();
            let _mount = crate::path::tests::scoped_mount_for_test(r"Q:\FolderSettings", &dir);
            Self {
                dir,
                path: to_wide_z(r"Q:\FolderSettings\"),
                _mount,
            }
        }

        unsafe fn call(&self, values: &mut Settings, action: DWORD) -> HRESULT {
            SHGetSetFolderCustomSettings(addr_of_mut!(*values).cast(), self.path.as_ptr(), action)
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    fn folder_settings_abi_and_ordinal() {
        let function: unsafe extern "win64" fn(*mut u8, LPCWSTR, DWORD) -> HRESULT =
            SHGetSetFolderCustomSettings;
        assert_eq!(
            crate::lookup("shell32.dll", "SHGetSetFolderCustomSettings"),
            Some(function as *const ())
        );
        assert_eq!(
            crate::lookup_ordinal("shell32.dll", 709),
            Some(function as *const ())
        );
        let set: unsafe extern "win64" fn(LPCWSTR, LPCWSTR, i32) -> HRESULT = SHSetLocalizedName;
        let get: unsafe extern "win64" fn(LPCWSTR, LPWSTR, UINT, *mut i32) -> HRESULT =
            SHGetLocalizedName;
        for (name, ptr) in [
            ("SHSetLocalizedName", set as *const ()),
            ("SHGetLocalizedName", get as *const ()),
            ("SHRemoveLocalizedName", SHRemoveLocalizedName as *const ()),
        ] {
            assert_eq!(crate::lookup("shell32.dll", name), Some(ptr));
        }
        assert_eq!(
            crate::lookup("windows_storage.dll", "SHSetLocalizedName"),
            Some(set as *const ())
        );
        assert_eq!(size_of::<Settings>(), 104);
        assert_eq!(offset_of!(Settings, info_tip), 40);
        assert_eq!(offset_of!(Settings, clsid), 56);
        assert_eq!(offset_of!(Settings, icon_file), 72);
        assert_eq!(offset_of!(Settings, icon_index), 84);
    }

    #[test]
    fn forcewrite_and_read_round_trip_unaligned_strings_index_and_clsid() {
        let folder = Folder::new();
        let mut info_in = to_wide_z("Résumé extras");
        let mut icon_in = to_wide_z("icons,large.dll");
        let mut id: [u8; 16] = std::array::from_fn(|i| i as u8);
        let mut settings = Settings {
            size: size_of::<Settings>() as u32,
            mask: FCSM_INFOTIP | FCSM_ICONFILE | FCSM_CLSID,
            info_tip: info_in.as_mut_ptr(),
            info_chars: 6,
            icon_file: icon_in.as_mut_ptr(),
            icon_index: -42,
            clsid: id.as_mut_ptr(),
            ..Default::default()
        };
        // A typed Settings store may leave its implicit padding uninitialized.
        let mut raw = [std::mem::MaybeUninit::new(0xa5u8); size_of::<Settings>() + 2];
        let mut info_out = [0xa5u8; 16];
        let mut icon_out = [0xa5u8; 66];
        let mut id_out = [0xa5u8; 18];
        unsafe {
            let unaligned = raw.as_mut_ptr().add(1).cast::<Settings>();
            unaligned.write_unaligned(settings);
            assert_eq!(
                SHGetSetFolderCustomSettings(
                    unaligned.cast(),
                    folder.path.as_ptr(),
                    FCS_FORCEWRITE
                ),
                S_OK
            );
            let stored = fs::read_to_string(folder.dir.join("desktop.ini")).unwrap();
            assert!(stored.contains("InfoTip=Résumé\r\n"));
            assert!(stored.contains("IconResource=icons,large.dll,-42\r\n"));
            assert!(stored.contains("CLSID={03020100-0504-0706-0809-0A0B0C0D0E0F}\r\n"));

            settings.info_tip = info_out.as_mut_ptr().add(1).cast();
            settings.info_chars = 7;
            settings.icon_file = icon_out.as_mut_ptr().add(1).cast();
            settings.icon_chars = 32;
            settings.icon_index = 0;
            settings.clsid = id_out.as_mut_ptr().add(1);
            unaligned.write_unaligned(settings);
            assert_eq!(
                SHGetSetFolderCustomSettings(unaligned.cast(), folder.path.as_ptr(), FCS_READ),
                S_OK
            );
            assert_eq!(from_wide(settings.info_tip), "Résumé");
            assert_eq!(from_wide(settings.icon_file), "icons,large.dll");
            assert_eq!(addr_of!((*unaligned).icon_index).read_unaligned(), -42);
            assert_eq!(&id_out[1..17], id.as_slice());
            assert_eq!(raw[0].assume_init(), 0xa5);
            assert_eq!(raw[raw.len() - 1].assume_init(), 0xa5);
            for bytes in [info_out.as_slice(), icon_out.as_slice(), id_out.as_slice()] {
                assert_eq!((bytes[0], bytes[bytes.len() - 1]), (0xa5, 0xa5));
            }
        }
    }

    #[test]
    fn conditional_write_keeps_legacy_icon_and_other_utf16_profile_entries() {
        let folder = Folder::new();
        let file = folder.dir.join("desktop.ini");
        let initial = "\u{feff}[.ShellClassInfo]\r\nIconFile=\"first.ico\"\r\nIconIndex=8\r\n[Other]\r\nKeep=1\r\n";
        fs::write(
            &file,
            initial
                .encode_utf16()
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<_>>(),
        )
        .unwrap();
        let mut tip = to_wide_z("hello");
        let mut icon = to_wide_z("other.ico");
        let mut values = Settings {
            size: 104,
            mask: FCSM_ICONFILE | FCSM_INFOTIP,
            info_tip: tip.as_mut_ptr(),
            icon_file: icon.as_mut_ptr(),
            icon_index: -12,
            ..Default::default()
        };
        unsafe {
            assert_eq!(folder.call(&mut values, FCS_WRITE), S_OK);
            let mut icon_out = [0u16; 16];
            let mut tip_out = [0u16; 16];
            let mut read = Settings {
                icon_file: icon_out.as_mut_ptr(),
                icon_chars: 16,
                info_tip: tip_out.as_mut_ptr(),
                info_chars: 16,
                ..values
            };
            assert_eq!(folder.call(&mut read, FCS_READ), S_OK);
            assert_eq!(from_wide(read.icon_file), "first.ico");
            assert_eq!(read.icon_index, 8);
            assert_eq!(from_wide(read.info_tip), "hello");
            assert_eq!(folder.call(&mut values, FCS_FORCEWRITE), S_OK);
            assert_eq!(folder.call(&mut read, FCS_READ), S_OK);
            assert_eq!(from_wide(read.icon_file), "other.ico");
            assert_eq!(read.icon_index, -12);
        }
        let bytes = fs::read(&file).unwrap();
        assert!(bytes.starts_with(&[0xff, 0xfe]));
        let units: Vec<_> = bytes[2..]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        let text = String::from_utf16(&units).unwrap();
        for entry in ["Keep=1", "IconFile=other.ico", "IconIndex=-12"] {
            assert!(text.contains(entry), "{entry}");
        }
    }

    #[test]
    fn folder_settings_reject_partial_output_invalid_fields_and_protected_writes() {
        let folder = Folder::new();
        let file = folder.dir.join("desktop.ini");
        let initial = b"[.ShellClassInfo]\r\nInfoTip=entry\r\nIconResource=test.ico\r\n";
        fs::write(&file, initial).unwrap();
        let mut info = [0x4141u16; 8];
        let mut icon = [0x4242u16; 8];
        let mut values = Settings {
            size: 104,
            mask: FCSM_ICONFILE | FCSM_INFOTIP,
            info_tip: info.as_mut_ptr(),
            info_chars: 8,
            icon_file: icon.as_mut_ptr(),
            icon_chars: 8,
            icon_index: 27,
            ..Default::default()
        };
        unsafe {
            assert_eq!(folder.call(&mut values, FCS_READ), INSUFFICIENT_BUFFER);
            assert_eq!(info, [0x4141; 8]);
            assert_eq!(icon, [0x4242; 8]);
            assert_eq!(values.icon_index, 27);
            values.icon_chars = 16;
            values.icon_file = usize::MAX as LPWSTR;
            assert_eq!(folder.call(&mut values, FCS_READ), E_POINTER);
            assert_eq!(info, [0x4141; 8]);
            assert_eq!(values.icon_index, 27);
            assert_eq!(
                folder.call(&mut values, FCS_FORCEWRITE),
                hresult_from_win32(err::ERROR_NOACCESS)
            );
            values.icon_chars = 8;
            values.icon_file = icon.as_mut_ptr();
            assert_eq!(
                SHGetSetFolderCustomSettings(usize::MAX as *mut u8, folder.path.as_ptr(), FCS_READ),
                E_POINTER
            );
            assert_eq!(
                SHGetSetFolderCustomSettings(null_mut(), null(), FCS_READ),
                E_FAIL
            );
            assert_eq!(folder.call(&mut values, 4), E_INVALIDARG);
            values.size = 8;
            assert_eq!(folder.call(&mut values, FCS_FORCEWRITE), E_INVALIDARG);
            values.size = 104;
            values.mask |= 0x01;
            assert_eq!(
                folder.call(&mut values, FCS_FORCEWRITE),
                hresult_from_win32(err::ERROR_NOT_SUPPORTED)
            );
            values.mask = FCSM_INFOTIP | FCSM_ICONFILE;
            let mut bad = to_wide_z("\r\nBad=x");
            values.icon_file = bad.as_mut_ptr();
            assert_eq!(folder.call(&mut values, FCS_FORCEWRITE), E_INVALIDARG);
            let _state = crate::path::tests::snapshot_protected_native_for_test();
            crate::path::protect_native_subtree(&folder.dir);
            values.mask = FCSM_INFOTIP;
            assert_eq!(
                folder.call(&mut values, FCS_FORCEWRITE),
                hresult_from_win32(err::ERROR_ACCESS_DENIED)
            );
        }
        assert_eq!(fs::read(file).unwrap(), initial);
    }

    #[test]
    fn desktop_ini_attributes_preserve_existing_folder_markers_and_permissions() {
        let folder = Folder::new();
        let profile = to_wide_z(r"Q:\FolderSettings\desktop.ini");
        let icon = to_wide_z("fixture.ico");
        let mut settings = Settings {
            size: size_of::<Settings>() as u32,
            mask: FCSM_ICONFILE,
            icon_file: icon.as_ptr().cast_mut(),
            ..Default::default()
        };
        let metadata = |name: &std::path::Path| {
            let value = fs::metadata(name).unwrap();
            (
                value.dev(),
                value.ino(),
                value.uid(),
                value.gid(),
                value.mode(),
            )
        };
        let before = metadata(&folder.dir);
        unsafe {
            let dir = folder.path.as_ptr();
            let initial = file::GetFileAttributesW(dir);
            assert_eq!(initial, file::FILE_ATTRIBUTE_DIRECTORY);
            assert_eq!(folder.call(&mut settings, FCS_FORCEWRITE), S_OK);
            assert_eq!(
                file::GetFileAttributesW(dir),
                initial | file::FILE_ATTRIBUTE_SYSTEM
            );
            let flags = file::GetFileAttributesW(profile.as_ptr());
            assert_eq!(flags, file::FILE_ATTRIBUTE_ARCHIVE | PROFILE_FLAGS);
            let ini = folder.dir.join("desktop.ini");
            let file_before = metadata(&ini);
            let readonly = initial | file::FILE_ATTRIBUTE_READONLY | file::FILE_ATTRIBUTE_HIDDEN;
            assert_eq!(file::SetFileAttributesW(dir, readonly), TRUE);
            let name = to_wide_z("fixture.dll");
            assert_eq!(SHSetLocalizedName(dir, name.as_ptr(), 12), S_OK);
            assert_eq!(file::GetFileAttributesW(dir), readonly);
            assert_eq!(file::GetFileAttributesW(profile.as_ptr()), flags);
            assert_eq!(SHRemoveLocalizedName(dir), S_OK);
            assert_eq!(file::GetFileAttributesW(dir), readonly);
            assert_eq!(file::GetFileAttributesW(profile.as_ptr()), flags);
            assert_eq!(metadata(&ini), file_before);
        }
        assert_eq!(metadata(&folder.dir), before);
    }

    #[test]
    fn read_only_profile_does_not_gain_write_access_or_modify_parent() {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let folder = Folder::new();
        let ini = folder.dir.join("desktop.ini");
        let original = b"[.ShellClassInfo]\r\nIconResource=original.ico,-2\r\n";
        let mut file = fs::File::options()
            .create_new(true)
            .write(true)
            .mode(0o444)
            .open(&ini)
            .unwrap();
        file.write_all(original).unwrap();
        drop(file);
        let before = fs::metadata(&ini).unwrap().mode();
        let profile = to_wide_z(r"Q:\FolderSettings\desktop.ini");
        let denied = hresult_from_win32(err::ERROR_ACCESS_DENIED);
        let mut icon = to_wide_z("replacement.ico");
        let mut settings = Settings {
            size: size_of::<Settings>() as u32,
            mask: FCSM_ICONFILE,
            icon_file: icon.as_mut_ptr(),
            ..Default::default()
        };
        assert_eq!(
            folder_metadata(r"Q:\FolderSettings").0,
            Some(("original.ico".into(), -2))
        );
        unsafe {
            let dir = folder.path.as_ptr();
            let flags = file::GetFileAttributesW(profile.as_ptr());
            assert_eq!(
                flags,
                file::FILE_ATTRIBUTE_ARCHIVE | file::FILE_ATTRIBUTE_READONLY
            );
            assert_eq!(folder.call(&mut settings, FCS_FORCEWRITE), denied);
            assert_eq!(SHSetLocalizedName(dir, icon.as_ptr(), 2), denied);
            assert_eq!(
                file::GetFileAttributesW(dir),
                file::FILE_ATTRIBUTE_DIRECTORY
            );
            assert_eq!(file::GetFileAttributesW(profile.as_ptr()), flags);
        }
        assert_eq!(fs::read(&ini).unwrap(), original);
        assert_eq!(fs::metadata(&ini).unwrap().mode(), before);
    }

    #[test]
    fn pinned_folder_metadata_uses_the_same_inode_and_preserves_the_file_position() {
        use std::io::{Seek, SeekFrom};

        let folder = Folder::new();
        let ini = folder.dir.join("desktop.ini");
        let held = folder.dir.join("held");
        let other = folder.dir.join("replacement");
        let text =
            "[.ShellClassInfo]\r\nCLSID=suppressed\r\nIconResource=\"résumé,large.dll\",-17\r\n";
        let bytes: Vec<_> = std::iter::once(0xfeffu16)
            .chain(text.encode_utf16())
            .flat_map(u16::to_le_bytes)
            .collect();
        fs::write(&ini, bytes).unwrap();
        let mut profile = fs::File::open(&ini).unwrap();
        profile.seek(SeekFrom::Start(3)).unwrap();
        fs::rename(&ini, &held).unwrap();
        fs::write(
            &other,
            b"[.ShellClassInfo]\r\nCLSID=first\r\nCLSID2=second\r\n",
        )
        .unwrap();
        std::os::unix::fs::symlink(&other, &ini).unwrap();
        let saved = last_error();
        set_last_error(0x1234);
        let result = folder_icon_metadata(&profile);
        let error = last_error();
        set_last_error(saved);
        assert_eq!(error, 0x1234);
        assert_eq!(profile.stream_position().unwrap(), 3);
        assert_eq!(
            result,
            (Some(("résumé,large.dll".into(), -17)), [None, None])
        );
        let replacement = fs::File::open(&other).unwrap();
        assert_eq!(
            folder_icon_metadata(&replacement),
            (None, [Some("first".into()), Some("second".into())])
        );
    }

    #[test]
    fn pinned_folder_metadata_bounds_bytes_and_utf16_section_units() {
        let folder = Folder::new();
        let ini = folder.dir.join("desktop.ini");
        let read = || folder_icon_metadata(&fs::File::open(&ini).unwrap());
        assert_eq!(
            folder_icon_metadata(&fs::File::open(&folder.dir).unwrap()),
            (None, [None, None])
        );
        fs::write(
            &ini,
            format!(
                "[.ShellClassInfo]\r\nCLSID=first\r\nKey={}\r\n",
                "x".repeat(MAX_SECTION)
            ),
        )
        .unwrap();
        assert_eq!(read(), (None, [None, None]));
        fs::write(&ini, b"[.ShellClassInfo]\r\nIconResource=before.ico,-2\r\n").unwrap();
        assert_eq!(read(), (Some(("before.ico".into(), -2)), [None, None]));
        fs::File::options()
            .write(true)
            .open(&ini)
            .unwrap()
            .set_len(1024 * 1024 + 1)
            .unwrap();
        assert_eq!(read(), (None, [None, None]));
    }

    #[test]
    fn profile_preflight_counts_bare_lines_and_retained_duplicate_keys() {
        let folder = Folder::new();
        let ini = folder.dir.join("desktop.ini");
        let mut tip = to_wide_z(&"v".repeat(64));
        let mut settings = Settings {
            size: size_of::<Settings>() as u32,
            mask: FCSM_INFOTIP,
            info_tip: tip.as_mut_ptr(),
            ..Default::default()
        };
        let tail = "x".repeat(MAX_SECTION - 50);
        for prefix in ["", "infotip="] {
            let original = format!("[.ShellClassInfo]\r\nInfoTip=ok\r\n{prefix}{tail}\r\n");
            fs::write(&ini, &original).unwrap();
            unsafe {
                assert_eq!(
                    folder.call(&mut settings, FCS_FORCEWRITE),
                    INSUFFICIENT_BUFFER
                );
            }
            assert_eq!(fs::read(&ini).unwrap(), original.as_bytes());
        }
        // A same-length change still fits, including the retained second key.
        let mut short = to_wide_z("hi");
        settings.info_tip = short.as_mut_ptr();
        unsafe {
            assert_eq!(folder.call(&mut settings, FCS_FORCEWRITE), S_OK);
        }
        let section = Section::read(r"Q:\FolderSettings\desktop.ini", SECTION).unwrap();
        assert_eq!(section.value("InfoTip"), Some("hi"));
        assert_eq!(section.entries[1].1.as_deref(), Some(tail.as_str()));
    }

    #[test]
    fn linked_profiles_are_readable_but_never_written_through_an_alias() {
        let folder = Folder::new();
        let ini = folder.dir.join("desktop.ini");
        let sibling = folder.dir.join("other");
        fs::create_dir(&sibling).unwrap();
        let original = sibling.join("settings.ini");
        let data = b"[.ShellClassInfo]\r\nIconResource=before.ico,-3\r\nLocalizedResourceName=@before.dll,-5\r\n";
        fs::write(&original, data).unwrap();
        fs::hard_link(&original, &ini).unwrap();
        assert_eq!(fs::metadata(&ini).unwrap().nlink(), 2);
        let dir = r"Q:\FolderSettings";
        assert_eq!(folder_metadata(dir).0, Some(("before.ico".into(), -3)));
        let mut replacement = to_wide_z("after.dll");
        let mut settings = Settings {
            size: size_of::<Settings>() as u32,
            mask: FCSM_ICONFILE,
            icon_file: replacement.as_mut_ptr(),
            ..Default::default()
        };
        let denied = hresult_from_win32(err::ERROR_ACCESS_DENIED);
        let profile = to_wide_z(r"Q:\FolderSettings\desktop.ini");
        unsafe {
            let path = folder.path.as_ptr();
            let folder_flags = file::GetFileAttributesW(path);
            let profile_flags = file::GetFileAttributesW(profile.as_ptr());
            assert_eq!(folder.call(&mut settings, FCS_FORCEWRITE), denied);
            assert_eq!(SHSetLocalizedName(path, replacement.as_ptr(), 6), denied);
            assert_eq!(SHRemoveLocalizedName(path), denied);
            assert_eq!(file::GetFileAttributesW(path), folder_flags);
            assert_eq!(file::GetFileAttributesW(profile.as_ptr()), profile_flags);
        }
        assert_eq!(fs::read(&ini).unwrap(), data);
        assert_eq!(fs::read(&original).unwrap(), data);
    }

    #[test]
    fn folder_icons_share_raw_profile_values_and_refuse_symlink_profiles() {
        let folder = Folder::new();
        let dir = r"Q:\FolderSettings";
        let file = r"Q:\FolderSettings\plain";
        let ini = folder.dir.join("desktop.ini");
        let data = folder.dir.join("plain");
        fs::write(
            &data,
            b"[.ShellClassInfo]\r\nIconResource=other.dll,-99\r\n",
        )
        .unwrap();
        assert!(folder_metadata(dir).0.is_none());
        fs::write(
            &ini,
            b"[.ShellClassInfo]\r\nIconFile=\"legacy.ico\"\r\nIconIndex=4\r\n",
        )
        .unwrap();
        assert_eq!(folder_metadata(dir).0, Some(("legacy.ico".into(), 4)));
        assert!(folder_metadata(file).0.is_none());
        let icon = r"%SystemRoot%\folder,icons.dll";
        fs::write(
            &ini,
            format!("[.ShellClassInfo]\r\nIconResource=\"{icon}\",-17\r\nIconFile=unused.ico\r\n"),
        )
        .unwrap();
        let saved = last_error();
        set_last_error(123);
        let value = folder_metadata(dir).0;
        let last = last_error();
        set_last_error(saved);
        assert_eq!(last, 123);
        assert_eq!(value, Some((icon.into(), -17)));
        fs::remove_file(&ini).unwrap();
        std::os::unix::fs::symlink(&data, &ini).unwrap();
        assert!(folder_metadata(dir).0.is_none());
    }

    #[test]
    fn folder_classes_never_override_an_explicit_icon_or_follow_profile_links() {
        let folder = Folder::new();
        let dir = r"Q:\FolderSettings";
        let ini = folder.dir.join("desktop.ini");
        let data = folder.dir.join("plain");
        let first = "{37DD3482-7990-402B-8CE3-725FA77C452A}";
        let second = "invalid class";
        let entries = format!("[.ShellClassInfo]\r\nclsid={first}\r\nCLSID2={second}\r\n");
        fs::write(&data, &entries).unwrap();
        assert_eq!(folder_metadata(dir).1, [None, None]);
        fs::write(&ini, &entries).unwrap();
        let saved = last_error();
        set_last_error(123);
        let classes = folder_metadata(dir).1;
        let last = last_error();
        set_last_error(saved);
        assert_eq!(last, 123);
        assert_eq!(classes, [Some(first.into()), Some(second.into())]);
        assert_eq!(folder_metadata(r"Q:\FolderSettings\plain").1, [None, None]);
        for key in [
            "IconResource",
            "IconResource=",
            "iconfile",
            "iconfile=",
            "IconFile=icon.ico",
            "IconResource=,bad",
        ] {
            fs::write(&ini, format!("{entries}{key}\r\n")).unwrap();
            assert_eq!(folder_metadata(dir).1, [None, None], "{key}");
        }
        fs::write(&ini, format!("[.ShellClassInfo]\r\nCLSID2={first}\r\n")).unwrap();
        assert_eq!(folder_metadata(dir).1, [None, Some(first.into())]);
        fs::remove_file(&ini).unwrap();
        std::os::unix::fs::symlink(&data, &ini).unwrap();
        assert_eq!(folder_metadata(dir).1, [None, None]);
    }

    #[test]
    fn localized_names_preserve_parsing_paths_and_other_desktop_entries() {
        let folder = Folder::new();
        let item = folder.dir.join("Café.lnk");
        fs::write(&item, b"original").unwrap();
        let ini = folder.dir.join("desktop.ini");
        fs::write(&ini, b"[.ShellClassInfo]\r\nInfoTip=preserved\r\n").unwrap();
        let file_path = to_wide_z(r"Q:\FolderSettings\Café.lnk");
        let module = r"%SystemRoot%\resources\shell,menu.dll";
        let resource = to_wide_z(module);
        let folder_resource = to_wide_z("folder.dll");
        let mut name_buf = [0xa5u8; MAX_PATH_CHARS * 2 + 2];
        let mut id_buf = [0xa5u8; 6];
        unsafe {
            let name = name_buf.as_mut_ptr().add(1).cast::<u16>();
            let id = id_buf.as_mut_ptr().add(1).cast::<i32>();
            assert_eq!(
                SHSetLocalizedName(file_path.as_ptr(), resource.as_ptr(), 104),
                S_OK
            );
            assert_eq!(
                SHSetLocalizedName(folder.path.as_ptr(), folder_resource.as_ptr(), 305),
                S_OK
            );
            let stored = fs::read_to_string(&ini).unwrap();
            assert!(stored.contains("[LocalizedFileNames]\r\n"));
            assert!(stored.contains(&format!("Café.lnk=@{module},-104\r\n")));
            assert!(stored.contains("LocalizedResourceName=@folder.dll,-305\r\n"));
            assert!(stored.contains("InfoTip=preserved\r\n"));

            let n = module.encode_utf16().count() as u32;
            assert_eq!(
                SHGetLocalizedName(file_path.as_ptr(), name, n, id),
                INSUFFICIENT_BUFFER
            );
            assert_eq!(name.read_unaligned(), 0xa5a5);
            assert_eq!(id.read_unaligned() as u32, 0xa5a5_a5a5);
            assert_eq!(
                SHGetLocalizedName(file_path.as_ptr(), name, n + 1, id),
                S_OK
            );
            assert_eq!(from_wide(name), module);
            assert_eq!(id.read_unaligned(), 104);
            assert_eq!(SHRemoveLocalizedName(file_path.as_ptr()), S_OK);
            assert_eq!(
                SHGetLocalizedName(file_path.as_ptr(), name, n + 1, id),
                hresult_from_win32(err::ERROR_FILE_NOT_FOUND)
            );
            assert_eq!(SHGetLocalizedName(folder.path.as_ptr(), name, 32, id), S_OK);
            assert_eq!(from_wide(name), "folder.dll");
            assert_eq!(id.read_unaligned(), 305);
            assert_eq!(SHRemoveLocalizedName(folder.path.as_ptr()), S_OK);
        }
        let after = fs::read_to_string(&ini).unwrap();
        assert!(after.contains("InfoTip=preserved\r\n"));
        assert!(!after.contains("Café.lnk=") && !after.contains("LocalizedResourceName="));
        assert_eq!(fs::read(&item).unwrap(), b"original");
        assert_eq!((name_buf[0], name_buf[name_buf.len() - 1]), (0xa5, 0xa5));
        assert_eq!((id_buf[0], id_buf[5]), (0xa5, 0xa5));
    }

    #[test]
    fn localized_metadata_never_follows_a_desktop_ini_symlink() {
        let folder = Folder::new();
        let metadata = folder.dir.join("unrelated.ini");
        let before = b"[.ShellClassInfo]\r\nLocalizedResourceName=@test.dll,-4\r\n";
        fs::write(&metadata, before).unwrap();
        std::os::unix::fs::symlink(&metadata, folder.dir.join("desktop.ini")).unwrap();
        let denied = hresult_from_win32(err::ERROR_ACCESS_DENIED);
        let path = folder.path.as_ptr();
        let mut name = [0u16; 64];
        let mut id = 0;
        unsafe {
            assert_eq!(
                SHGetLocalizedName(path, name.as_mut_ptr(), 64, &mut id),
                denied
            );
            assert_eq!(
                SHSetLocalizedName(path, to_wide_z("other.dll").as_ptr(), 12),
                denied
            );
            assert_eq!(SHRemoveLocalizedName(path), denied);
        }
        assert_eq!(fs::read(metadata).unwrap(), before);
        assert_eq!(id, 0);
        assert_eq!(name, [0; 64]);
    }

    #[test]
    fn localization_requires_valid_resource_and_writable_metadata() {
        let folder = Folder::new();
        let module = to_wide_z("menu.dll");
        let path = folder.path.as_ptr();
        let ini = folder.dir.join("desktop.ini");
        let mut out = [0u16; 64];
        let mut id = 0;
        unsafe {
            assert_eq!(SHSetLocalizedName(path, module.as_ptr(), 0), E_INVALIDARG);
            assert_eq!(
                SHSetLocalizedName(path, to_wide_z("menu.dll\r\nbad=1").as_ptr(), 3),
                E_INVALIDARG
            );
            assert_eq!(
                SHSetLocalizedName(to_wide_z("relative.exe").as_ptr(), module.as_ptr(), 1),
                E_INVALIDARG
            );
            assert_eq!(
                SHGetLocalizedName(path, null_mut(), 1, &mut id),
                E_INVALIDARG
            );
            assert!(SHRemoveLocalizedName(path) < 0);
            assert!(!ini.exists());
            assert_eq!(SHSetLocalizedName(path, module.as_ptr(), 5), S_OK);
            assert_eq!(
                SHGetLocalizedName(path, out.as_mut_ptr(), 64, usize::MAX as *mut i32),
                E_POINTER
            );
            assert_eq!(out, [0; 64]);
            assert_eq!(
                SHGetLocalizedName(path, usize::MAX as LPWSTR, 64, &mut id),
                E_POINTER
            );
            assert_eq!(id, 0);
            let bad = b"[.ShellClassInfo]\r\nLocalizedResourceName=@broken.dll,-2147483648\r\n";
            fs::write(&ini, bad).unwrap();
            assert_eq!(
                SHGetLocalizedName(path, out.as_mut_ptr(), 64, &mut id),
                BAD_DATA
            );
            let _state = crate::path::tests::snapshot_protected_native_for_test();
            crate::path::protect_native_subtree(&folder.dir);
            assert_eq!(
                SHSetLocalizedName(path, module.as_ptr(), 1),
                hresult_from_win32(err::ERROR_ACCESS_DENIED)
            );
            assert_eq!(
                SHRemoveLocalizedName(path),
                hresult_from_win32(err::ERROR_ACCESS_DENIED)
            );
            assert_eq!(fs::read(ini).unwrap(), bad);
        }
    }
}
