//! Registry-backed file and protocol associations. Adapted from Wine
//! 12.0-rc2 dlls/{shell32,shlwapi}/assoc.c and include/shlwapi.h,
//! Copyright 2002 Jon Griffiths. SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! Follow the Microsoft SDK's IQueryAssociations contract for the key,
//! string, and byte-count interfaces. Queries inspect the guest registry
//! and VFS only. Looking up a command must never run it.

use crate::advapi32 as reg;
use crate::com::{
    com_add_ref, com_release, guid, qi_helper, read_guid, register_host_vtable, write_null_out,
    ComObj, Guid, IID_IUnknown,
};
use crate::misc::shell32::{accessible, checked_units, registry_default, registry_string};
use crate::strings::to_wide_z;
use crate::types::*;
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::{Arc, OnceLock, RwLock};

pub(super) mod compat;
mod handlers;
pub use handlers::{SHAssocEnumHandlers, SHAssocEnumHandlersForProtocolByApplication};

pub(super) mod source;
pub(in crate::misc) use source::QuerySourceCreateFromKeyEx;
pub(super) mod verbs;
mod registration;
pub(in crate::misc) use registration::effective_protocol;
pub use registration::SHCreateAssociationRegistration;

const CLSID_QUERY: Guid = guid("a07034fd-6caa-4954-ac3f-97a27216f98a");
const IID_QUERY: Guid = guid("c46ca590-3c3f-11d2-bee6-0000f805ca57");

const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;
const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as i32;
const E_UNEXPECTED: HRESULT = 0x8000_ffffu32 as i32;
const NO_ASSOCIATION: HRESULT = 0x8007_0483u32 as i32;
const FILE_NOT_FOUND: HRESULT = 0x8007_0002u32 as i32;
const SHORT_BUFFER: HRESULT = 0x8007_007au32 as i32;
const HKCR: HANDLE = 0x8000_0000usize as HANDLE;
const HKCU: HANDLE = 0x8000_0001usize as HANDLE;
const HKLM: HANDLE = 0x8000_0002usize as HANDLE;
const KEY_READ: u32 = 0x20019;
const NO_REMAP_CLSID: u32 = 0x1;
const BY_EXE: u32 = 0x2;
const DEFAULT_STAR: u32 = 0x4;
const DEFAULT_FOLDER: u32 = 0x8;
const NO_USER_SETTINGS: u32 = 0x10;
const NO_TRUNCATE: u32 = 0x20;
const VERIFY: u32 = 0x40;
const REMAP_RUNDLL: u32 = 0x80;
const IGNORE_BASE_CLASS: u32 = 0x200;
const IGNORE_UNKNOWN: u32 = 0x400;
const FIXED_PROGID: u32 = 0x800;
const IS_PROTOCOL: u32 = 0x1000;
const FULL_URI: u32 = 0x4000;
const PER_MACHINE: u32 = 0x8000;
const NO_USER: u32 = NO_USER_SETTINGS | PER_MACHINE;
const STRING_LIMIT: usize = 32768;

fn win32(status: u32) -> HRESULT {
    if status == 0 {
        S_OK
    } else {
        (0x8007_0000 | (status & 0xffff)) as HRESULT
    }
}

// Keep a reference to the underlying open key, not the caller's handle.
// Reopening another name or replacing a query's state never closes a handle
// owned by the guest. The opened key also follows registry key deletion.
struct Key(usize);

impl Drop for Key {
    fn drop(&mut self) {
        unsafe {
            reg::RegCloseKey(self.raw());
        }
    }
}

impl Key {
    fn raw(&self) -> HANDLE {
        self.0 as HANDLE
    }

    fn open(root: HANDLE, path: &str) -> Result<Self, HRESULT> {
        if root.is_null() || path.contains('\0') {
            return Err(E_INVALIDARG);
        }
        let mut key = null_mut();
        let status =
            unsafe { reg::RegOpenKeyExW(root, to_wide_z(path).as_ptr(), 0, KEY_READ, &mut key) };
        if status != 0 {
            return Err(win32(status));
        }
        Ok(Self(key as usize))
    }

    fn child(&self, path: &str) -> Result<Self, HRESULT> {
        Self::open(self.raw(), path)
    }

    fn returned_handle(&self) -> Result<HANDLE, HRESULT> {
        Ok(std::mem::ManuallyDrop::new(self.child("")?).raw())
    }

    fn class(name: &str, flags: u32) -> Option<Self> {
        if name.is_empty() {
            return None;
        }
        let path = format!(r"Software\Classes\{name}");
        // The runtime maintains distinct HKCR and HKCU/HKLM stores. Check
        // the user view first unless a caller requested machine settings.
        if flags & NO_USER == 0 {
            if let Ok(key) = Self::open(HKCU, &path) {
                return Some(key);
            }
        }
        Self::open(HKCR, name)
            .or_else(|_| Self::open(HKLM, &path))
            .ok()
    }

    fn text(&self, path: &str, name: Option<&str>) -> Option<String> {
        if let Some(name) = name {
            registry_string(self.raw(), path, Some(name))
        } else {
            registry_default(self.raw(), path)
        }
    }

    fn data(&self, name: &str) -> Result<Vec<u8>, HRESULT> {
        let name = to_wide_z(name);
        let read = |dst: *mut u8, n: &mut u32| unsafe {
            reg::RegQueryValueExW(self.raw(), name.as_ptr(), null_mut(), null_mut(), dst, n)
        };
        let mut n = 0;
        let status = read(null_mut(), &mut n);
        if status != 0 {
            return Err(win32(status));
        }
        let mut data = Vec::new();
        data.try_reserve_exact(n as usize)
            .map_err(|_| E_OUTOFMEMORY)?;
        data.resize(n as usize, 0);
        let status = read(data.as_mut_ptr(), &mut n);
        if status != 0 {
            return Err(win32(status));
        }
        data.truncate(n as usize);
        Ok(data)
    }

    fn subkey_name(&self, index: u32) -> Option<String> {
        // The registry limits an individual component to 255 UTF-16 units.
        let mut buf = [0u16; 256];
        let mut n = buf.len() as u32;
        let status = unsafe {
            reg::RegEnumKeyExW(
                self.raw(),
                index,
                buf.as_mut_ptr(),
                &mut n,
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
            )
        };
        if status != 0 {
            return None;
        }
        String::from_utf16(buf.get(..n as usize)?).ok()
    }
}

fn valid_component(s: &str) -> bool {
    !s.is_empty() && !s.contains(['\\', '/', '\0'])
}

fn user_choice(value: &str, ty: u32) -> Option<String> {
    let path = match ty {
        0 if value.starts_with('.') && valid_component(value) => format!(
            r"Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts\{value}\UserChoice"
        ),
        1 if valid_component(value) => format!(
            r"Software\Microsoft\Windows\Shell\Associations\UrlAssociations\{value}\UserChoice"
        ),
        3 if !value.is_empty() && !value.contains('\\') => format!(
            r"Software\Microsoft\Windows\Shell\Associations\MIMEAssociations\{value}\UserChoice"
        ),
        _ => return None,
    };
    registry_string(HKCU, &path, Some("ProgId")).filter(|s| valid_component(s))
}

fn application_name(path: &str) -> &str {
    path.rsplit(['\\', '/']).next().unwrap_or(path)
}

fn scheme(uri: &str) -> Result<&str, HRESULT> {
    let (prefix, _) = uri.split_once(':').ok_or(E_INVALIDARG)?;
    let mut chars = prefix.bytes();
    if !chars.next().is_some_and(|b| b.is_ascii_alphabetic())
        || !chars.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
    {
        return Err(E_INVALIDARG);
    }
    Ok(prefix)
}

struct Association {
    source: Option<Arc<Key>>,
    class: Option<Arc<Key>>,
    progid: Option<String>,
    flags: u32,
}

impl Association {
    fn from_key(key: HANDLE, flags: u32) -> Result<Self, HRESULT> {
        let owned = Arc::new(Key::open(key, "")?);
        Ok(Self {
            source: Some(owned.clone()),
            class: Some(owned),
            progid: None,
            flags,
        })
    }

    fn by_name(mut flags: u32, name: &str) -> Result<Self, HRESULT> {
        if flags & !0xffff != 0 {
            // App-to-app contracts require packaged application metadata.
            log::warn!("IQueryAssociations::Init unsupported association flags {flags:#x}");
            return Err(E_NOTIMPL);
        }
        // ASSOCF_INIT_FOR_FILE (0x2000) describes a fixed ProgID. Dots
        // in that name are not a file extension to strip or remap.
        if flags & FIXED_PROGID != 0 {
            flags |= NO_USER_SETTINGS;
        }
        let mut name = name;
        if flags & FULL_URI != 0 {
            name = scheme(name)?;
            flags |= IS_PROTOCOL;
        }
        let path;
        if flags & BY_EXE != 0 {
            let leaf = application_name(name);
            if !valid_component(leaf) {
                return Err(E_INVALIDARG);
            }
            path = format!(r"Applications\{leaf}");
            name = &path;
        } else if name.starts_with('{') && flags & FIXED_PROGID == 0 {
            path = format!(r"CLSID\{name}");
            if Key::class(&path, flags).is_some() {
                name = &path;
            }
        }
        let mut source = Key::class(name, flags).map(Arc::new);
        let mut progid = None;
        if flags & FIXED_PROGID == 0 && name.starts_with('.') {
            if flags & NO_USER == 0 {
                progid = user_choice(name, 0);
            }
            if progid.is_none() {
                progid = source
                    .as_ref()
                    .and_then(|k| k.text("", None))
                    .filter(|s| valid_component(s));
            }
        } else if flags & FIXED_PROGID == 0 && flags & IS_PROTOCOL != 0 && flags & NO_USER == 0 {
            progid = user_choice(name, 1);
        } else if flags & (FIXED_PROGID | NO_REMAP_CLSID) == 0
            && (name.starts_with('{') || name.starts_with("CLSID\\"))
        {
            progid = source
                .as_ref()
                .and_then(|k| k.text("ProgID", None))
                .filter(|s| valid_component(s));
        }
        if flags & IGNORE_UNKNOWN != 0
            && progid
                .as_deref()
                .unwrap_or(name)
                .eq_ignore_ascii_case("Unknown")
        {
            return Err(NO_ASSOCIATION);
        }
        let mut class = if let Some(id) = &progid {
            Key::class(id, flags).map(Arc::new)
        } else if !name.starts_with('.') || flags & FIXED_PROGID != 0 {
            if source.is_some() {
                progid = Some(name.to_string());
            }
            source.clone()
        } else {
            None
        };
        if class.is_none() && flags & (DEFAULT_STAR | DEFAULT_FOLDER) != 0 {
            let fallback = if flags & DEFAULT_STAR != 0 {
                "*"
            } else {
                "Folder"
            };
            if let Some(key) = Key::class(fallback, flags) {
                class = Some(Arc::new(key));
                progid = Some(fallback.to_string());
            }
        }
        if source.is_none() {
            source = class.clone();
        }
        if source.is_none() && flags & IGNORE_UNKNOWN != 0 {
            return Err(NO_ASSOCIATION);
        }
        Ok(Self {
            source,
            class,
            progid,
            flags,
        })
    }

    fn root(&self) -> Result<&Key, HRESULT> {
        self.class
            .as_deref()
            .or(self.source.as_deref())
            .ok_or(NO_ASSOCIATION)
    }

    fn base(&self) -> Option<Key> {
        if self.flags & IGNORE_BASE_CLASS != 0 {
            return None;
        }
        let name = self.root().ok()?.text("", Some("BaseClass"))?;
        Key::class(&name, self.flags)
    }

    fn verb(&self, extra: Option<&str>) -> Result<Key, HRESULT> {
        let root = self.root()?;
        let shell = root
            .child("shell")
            // AssocQueryStringByKey also accepts a file extension key
            // whose unnamed value refers to the actual ProgID.
            .or_else(|_| {
                let id = root
                    .text("", None)
                    .filter(|s| valid_component(s))
                    .ok_or(FILE_NOT_FOUND)?;
                Key::class(&id, self.flags)
                    .ok_or(FILE_NOT_FOUND)?
                    .child("shell")
            })
            .or_else(|_| self.source.as_deref().ok_or(NO_ASSOCIATION)?.child("shell"))
            .or_else(|_| self.base().ok_or(FILE_NOT_FOUND)?.child("shell"))?;
        if let Some(verb) = extra.filter(|s| !s.is_empty()) {
            if !valid_component(verb) {
                return Err(E_INVALIDARG);
            }
            return shell.child(verb);
        }
        if let Some(verbs) = shell.text("", None) {
            for verb in verbs
                .split(',')
                .map(str::trim)
                .filter(|v| valid_component(v))
            {
                if let Ok(key) = shell.child(verb) {
                    return Ok(key);
                }
            }
        }
        if let Ok(key) = shell.child("open") {
            return Ok(key);
        }
        let name = shell.subkey_name(0).ok_or(FILE_NOT_FOUND)?;
        shell.child(&name)
    }

    fn command(&self, extra: Option<&str>) -> Result<String, HRESULT> {
        self.verb(extra)?
            .text("command", None)
            .ok_or(FILE_NOT_FOUND)
    }

    fn executable(&self, flags: u32, extra: Option<&str>) -> Result<String, HRESULT> {
        let cmd = self.command(extra)?;
        let (path, rest) = command_image(&cmd)?;
        if flags & REMAP_RUNDLL != 0
            && ["rundll.exe", "rundll32.exe"]
                .iter()
                .any(|n| n.eq_ignore_ascii_case(application_name(&path)))
        {
            let rest = rest.trim_start();
            let dll = if let Some(quoted) = rest.strip_prefix('"') {
                quoted.split_once('"').ok_or(FILE_NOT_FOUND)?.0
            } else {
                rest.split_once(',').ok_or(FILE_NOT_FOUND)?.0.trim_end()
            };
            return find_file(dll).ok_or(FILE_NOT_FOUND);
        }
        Ok(path)
    }

    fn text(&self, flags: u32, kind: u32, extra: Option<&str>) -> Result<String, HRESULT> {
        let root = self.root()?;
        let source = self.source.as_deref().unwrap_or(root);
        let value = |name: &str| {
            root.text("", Some(name))
                .or_else(|| self.base()?.text("", Some(name)))
        };
        let result = match kind {
            1 => {
                let command = self.command(extra)?;
                if flags & VERIFY != 0 {
                    command_image(&command)?;
                }
                return Ok(command);
            }
            2 => return self.executable(flags, extra),
            3 => value("FriendlyTypeName")
                .and_then(localized)
                .or_else(|| root.text("", None)),
            4 => {
                let path = self.executable(flags, extra)?;
                let leaf = application_name(&path);
                let friendly = Key::class(&format!(r"Applications\{leaf}"), self.flags)
                    .and_then(|app| app.text("", Some("FriendlyAppName")))
                    .and_then(localized);
                Some(
                    friendly
                        .or_else(|| file_description(&path))
                        .unwrap_or_else(|| {
                            leaf.rsplit_once('.')
                                .map_or(leaf, |(stem, _)| stem)
                                .to_string()
                        }),
                )
            }
            5 => value("NoOpen"),
            6 => source.text("ShellNew", extra),
            7..=10 => {
                let verb = self.verb(extra)?;
                let suffix = [
                    "ddeexec",
                    r"ddeexec\ifexec",
                    r"ddeexec\application",
                    r"ddeexec\topic",
                ];
                verb.text(suffix[(kind - 7) as usize], None)
            }
            11 => value("InfoTip").and_then(localized),
            12 => value("QuickTip"),
            13 => value("TileInfo"),
            14 => return source.text("", Some("Content Type")).ok_or(FILE_NOT_FOUND),
            15 => root
                .text("DefaultIcon", None)
                .or_else(|| self.class.is_none().then(|| "shell32.dll,0".to_string())),
            16 => {
                let id = extra.ok_or(E_INVALIDARG)?;
                let mut guid = [0u8; 16];
                let hr = unsafe {
                    crate::misc::ole32::CLSIDFromString(to_wide_z(id).as_ptr(), guid.as_mut_ptr())
                };
                if hr < 0 {
                    return Err(hr);
                }
                let path = format!(r"ShellEx\{id}");
                source.text(&path, None).or_else(|| root.text(&path, None))
            }
            17 => self.verb(extra)?.text("DropTarget", Some("CLSID")),
            18 => self.verb(extra)?.text("command", Some("DelegateExecute")),
            20 => self.progid.clone(),
            21 => value("AppUserModelID"),
            _ => {
                log::warn!("IQueryAssociations::GetString unsupported ASSOCSTR {kind}");
                return Err(E_NOTIMPL);
            }
        };
        result.ok_or(NO_ASSOCIATION)
    }

    fn key(&self, flags: u32, kind: u32, extra: Option<&str>) -> Result<HANDLE, HRESULT> {
        let root = self.root()?;
        match kind {
            1 | 3 => root.returned_handle(),
            2 => {
                let path = self.executable(flags, extra)?;
                let app = format!(r"Applications\{}", application_name(&path));
                Key::class(&app, self.flags)
                    .ok_or(NO_ASSOCIATION)?
                    .returned_handle()
            }
            4 => self.base().ok_or(NO_ASSOCIATION)?.returned_handle(),
            _ => Err(E_INVALIDARG),
        }
    }
}

pub(in crate::misc) fn open_command(name: &str) -> Option<String> {
    Association::by_name(0, name)
        .ok()?
        .command(Some("open"))
        .ok()
}

pub(super) fn class_value(name: &str, value: &str) -> Option<String> {
    Key::class(name, 0)?.text("", Some(value))
}

// Wine 12.0-rc2 dlls/shlwapi/ordinal.c, SHPinDllOfCLSID.
// This ordinal acquires a normal module reference, not a permanent PIN.
// Never feed a command line, UNC path, traversal or host-root passthrough
// from a registration to the guest loader.
fn server_image(id: &str) -> Result<String, DWORD> {
    use crate::kernel32::module;
    let path = format!(r"CLSID\{id}\InprocServer32");
    let key = Key::class(&path, 0).ok_or(err::ERROR_MOD_NOT_FOUND)?;
    let mut raw = [0u16; 260];
    let mut size = (raw.len() * 2) as u32;
    let mut kind = 0;
    let code = unsafe {
        reg::RegQueryValueExW(
            key.raw(),
            null(),
            null_mut(),
            &mut kind,
            raw.as_mut_ptr().cast(),
            &mut size,
        )
    };
    if code != 0 {
        return Err(code);
    }
    if kind != 1 || size < 4 || size % 2 != 0 || size as usize > raw.len() * 2 {
        return Err(err::ERROR_INVALID_DATA);
    }
    let units = &raw[..size as usize / 2];
    let Some(units) = units.strip_suffix(&[0]) else {
        return Err(err::ERROR_INVALID_DATA);
    };
    let name = String::from_utf16(units).map_err(|_| err::ERROR_INVALID_NAME)?;
    if name.contains(['\0', '"', '*', '?', '<', '>', '|', '\r', '\n'])
        || name.trim() != name
        || matches!(name.as_str(), "" | "." | "..")
    {
        return Err(err::ERROR_INVALID_NAME);
    }
    if !name.contains(['\\', '/', ':']) {
        // Only already-loaded images and runtime builtins have an
        // unambiguous identity for a registration with no directory.
        return if module::lookup_loaded_module(&name, None).is_some()
            || crate::find_builtin(&name).is_some()
        {
            Ok(name)
        } else {
            Err(err::ERROR_MOD_NOT_FOUND)
        };
    }
    let name = name.replace('/', "\\");
    let bytes = name.as_bytes();
    if bytes.len() < 4
        || !bytes[0].is_ascii_alphabetic()
        || &bytes[1..3] != b":\\"
        || name[3..]
            .split('\\')
            .any(|part| matches!(part, "" | "." | "..") || part.contains(':'))
    {
        return Err(err::ERROR_INVALID_NAME);
    }
    if module::lookup_loaded_module(&name, None).is_none() {
        let host = crate::misc::shell32::checked_host(&name, false)?;
        if !host.symlink_metadata().is_ok_and(|m| m.is_file()) {
            return Err(err::ERROR_MOD_NOT_FOUND);
        }
    }
    Ok(name)
}

pub(super) unsafe extern "win64" fn SHPinDllOfCLSID(id: *const u8) -> HMODULE {
    if !accessible(id, 16, false) {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return null_mut();
    }
    let name = match server_image(&crate::misc::guid_string(id)) {
        Ok(name) => name,
        Err(code) => {
            crate::teb::set_last_error(code);
            return null_mut();
        }
    };
    if crate::try_loader().is_none() {
        crate::teb::set_last_error(err::ERROR_MOD_NOT_FOUND);
        return null_mut();
    }
    crate::kernel32::module::LoadLibraryExW(to_wide_z(&name).as_ptr(), null_mut(), 0)
}

fn find_file(name: &str) -> Option<String> {
    if name.is_empty() || name.contains(['*', '?', '"', '\0']) {
        return None;
    }
    let name = to_wide_z(name);
    let mut out = [0u16; 260];
    let n = unsafe {
        crate::kernel32::file::SearchPathW(
            null(),
            name.as_ptr(),
            null(),
            out.len() as u32,
            out.as_mut_ptr(),
            null_mut(),
        )
    } as usize;
    if n == 0
        || n >= out.len()
        || unsafe { crate::kernel32::file::GetFileAttributesW(out.as_ptr()) } & 0x10 != 0
    {
        return None;
    }
    String::from_utf16(&out[..n]).ok()
}

fn command_image(command: &str) -> Result<(String, &str), HRESULT> {
    let command = command.trim_start();
    if let Some(quoted) = command.strip_prefix('"') {
        let (exe, rest) = quoted.split_once('"').ok_or(FILE_NOT_FOUND)?;
        return find_file(exe).map(|p| (p, rest)).ok_or(FILE_NOT_FOUND);
    }
    for (offset, _) in command.match_indices([' ', '\t']) {
        // The unquoted parser probes progressively longer executable
        // names. Stop at Wine's MAX_PATH bound, even for long argument lists.
        if command[..offset].encode_utf16().count() >= 260 {
            return Err(FILE_NOT_FOUND);
        }
        if let Some(exe) = find_file(&command[..offset]) {
            return Ok((exe, &command[offset..]));
        }
    }
    find_file(command)
        .map(|exe| (exe, ""))
        .ok_or(FILE_NOT_FOUND)
}

fn localized(value: String) -> Option<String> {
    if !value.starts_with('@') {
        return Some(value);
    }
    let mut buf = vec![0u16; STRING_LIMIT];
    let hr = unsafe {
        super::SHLoadIndirectString(
            to_wide_z(&value).as_ptr(),
            buf.as_mut_ptr(),
            buf.len() as u32,
            null_mut(),
        )
    };
    if hr < 0 {
        return None;
    }
    String::from_utf16(&buf[..buf.iter().position(|&x| x == 0)?]).ok()
}

fn file_description(path: &str) -> Option<String> {
    crate::misc::shell32::version_string(path, "FileDescription")
}

unsafe fn input(ptr: *const u8, wide: bool) -> Result<Option<String>, HRESULT> {
    if ptr.is_null() {
        return Ok(None);
    }
    if wide {
        let units = checked_units::<u16>(ptr.cast(), STRING_LIMIT).map_err(|_| E_INVALIDARG)?;
        if units.len() == STRING_LIMIT {
            return Err(E_INVALIDARG);
        }
        String::from_utf16(&units)
            .map(Some)
            .map_err(|_| E_INVALIDARG)
    } else {
        let bytes = checked_units(ptr, STRING_LIMIT).map_err(|_| E_INVALIDARG)?;
        if bytes.len() == STRING_LIMIT {
            return Err(E_INVALIDARG);
        }
        String::from_utf8(bytes).map(Some).map_err(|_| E_INVALIDARG)
    }
}

unsafe fn association(
    flags: u32,
    name: *const u8,
    key: HANDLE,
    wide: bool,
) -> Result<Association, HRESULT> {
    if let Some(name) = input(name, wide)? {
        Association::by_name(flags, &name)
    } else {
        Association::from_key(key, flags)
    }
}

unsafe fn copy_units<U: Copy + Default>(
    units: &[U],
    flags: u32,
    dst: *mut U,
    count: *mut u32,
) -> HRESULT {
    let Ok(required) = u32::try_from(units.len()) else {
        return E_OUTOFMEMORY;
    };
    if dst.is_null() {
        count.write_unaligned(required);
        return S_FALSE;
    }
    let cap = count.read_unaligned();
    let to_write = if cap < required && flags & NO_TRUNCATE != 0 {
        cap.min(1)
    } else {
        cap.min(required)
    };
    if to_write > 0 && !accessible(dst, to_write as usize, true) {
        return E_POINTER;
    }
    count.write_unaligned(required);
    if cap < required && flags & NO_TRUNCATE != 0 {
        if cap > 0 {
            dst.write_unaligned(U::default());
        }
        return E_POINTER;
    }
    // Wine copies the available prefix, without adding an extra terminator,
    // when truncation is allowed. Use bytes for packed UTF-16 destinations.
    let size = cap.min(required) as usize * std::mem::size_of::<U>();
    if size != 0 {
        std::ptr::copy_nonoverlapping(units.as_ptr().cast::<u8>(), dst.cast::<u8>(), size);
    }
    if cap < required {
        SHORT_BUFFER
    } else {
        S_OK
    }
}

unsafe fn query_string(
    assoc: Result<Arc<Association>, HRESULT>,
    flags: u32,
    kind: u32,
    extra: *const u8,
    out: *mut u8,
    count: *mut u32,
    wide: bool,
) -> HRESULT {
    if count.is_null() {
        return E_UNEXPECTED;
    }
    if !accessible(count, 1, true) {
        return E_POINTER;
    }
    let result = assoc.and_then(|assoc| {
        let extra = input(extra, wide)?;
        assoc.text(flags, kind, extra.as_deref())
    });
    match result {
        Ok(text) if wide => copy_units(&to_wide_z(&text), flags, out.cast(), count),
        Ok(text) => {
            let mut bytes = text.into_bytes();
            bytes.push(0);
            copy_units(&bytes, flags, out, count)
        }
        Err(hr) => hr,
    }
}

unsafe fn query_key(
    assoc: Result<Arc<Association>, HRESULT>,
    flags: u32,
    kind: u32,
    extra: *const u8,
    out: *mut HANDLE,
    wide: bool,
) -> HRESULT {
    if !accessible(out, 1, true) {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    let result = assoc.and_then(|assoc| {
        let extra = input(extra, wide)?;
        assoc.key(flags, kind, extra.as_deref())
    });
    match result {
        Ok(key) => {
            out.write_unaligned(key);
            S_OK
        }
        Err(hr) => hr,
    }
}

pub unsafe extern "win64" fn AssocQueryStringW(
    flags: u32,
    kind: u32,
    name: LPCWSTR,
    extra: LPCWSTR,
    out: LPWSTR,
    count: *mut u32,
) -> HRESULT {
    if count.is_null() {
        return E_UNEXPECTED;
    }
    let assoc = association(flags, name.cast(), null_mut(), true).map(Arc::new);
    query_string(assoc, flags, kind, extra.cast(), out.cast(), count, true)
}

pub unsafe extern "win64" fn AssocQueryStringA(
    flags: u32,
    kind: u32,
    name: LPCSTR,
    extra: LPCSTR,
    out: LPSTR,
    count: *mut u32,
) -> HRESULT {
    if count.is_null() {
        return E_UNEXPECTED;
    }
    let assoc = association(flags, name, null_mut(), false).map(Arc::new);
    query_string(assoc, flags, kind, extra, out, count, false)
}

pub unsafe extern "win64" fn AssocQueryStringByKeyW(
    flags: u32,
    kind: u32,
    key: HANDLE,
    extra: LPCWSTR,
    out: LPWSTR,
    count: *mut u32,
) -> HRESULT {
    let assoc = Association::from_key(key, flags).map(Arc::new);
    query_string(assoc, flags, kind, extra.cast(), out.cast(), count, true)
}

pub unsafe extern "win64" fn AssocQueryStringByKeyA(
    flags: u32,
    kind: u32,
    key: HANDLE,
    extra: LPCSTR,
    out: LPSTR,
    count: *mut u32,
) -> HRESULT {
    let assoc = Association::from_key(key, flags).map(Arc::new);
    query_string(assoc, flags, kind, extra, out, count, false)
}

pub unsafe extern "win64" fn AssocQueryKeyW(
    flags: u32,
    kind: u32,
    name: LPCWSTR,
    extra: LPCWSTR,
    out: *mut HANDLE,
) -> HRESULT {
    let assoc = association(flags, name.cast(), null_mut(), true).map(Arc::new);
    query_key(assoc, flags, kind, extra.cast(), out, true)
}

pub unsafe extern "win64" fn AssocQueryKeyA(
    flags: u32,
    kind: u32,
    name: LPCSTR,
    extra: LPCSTR,
    out: *mut HANDLE,
) -> HRESULT {
    let assoc = association(flags, name, null_mut(), false).map(Arc::new);
    query_key(assoc, flags, kind, extra, out, false)
}

#[derive(Default)]
struct Query(RwLock<Option<Arc<Association>>>);
type This = *mut ComObj<Query>;

unsafe fn current(this: This) -> Result<Arc<Association>, HRESULT> {
    if this.is_null() {
        return Err(E_INVALIDARG);
    }
    ComObj::inner(this)
        .0
        .read()
        .unwrap()
        .clone()
        .ok_or(NO_ASSOCIATION)
}

unsafe extern "win64" fn query_interface(
    this: This,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, iid, out, &[IID_QUERY])
}

unsafe extern "win64" fn init(
    this: This,
    flags: u32,
    name: LPCWSTR,
    key: HANDLE,
    _hwnd: HWND,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let state = association(flags, name.cast(), key, true);
    let status = state.as_ref().err().copied().unwrap_or(S_OK);
    let previous = {
        let mut slot = ComObj::inner(this).0.write().unwrap();
        std::mem::replace(&mut *slot, state.ok().map(Arc::new))
    };
    drop(previous);
    status
}

unsafe extern "win64" fn get_string(
    this: This,
    flags: u32,
    kind: u32,
    extra: LPCWSTR,
    out: LPWSTR,
    count: *mut u32,
) -> HRESULT {
    query_string(
        current(this),
        flags,
        kind,
        extra.cast(),
        out.cast(),
        count,
        true,
    )
}

unsafe extern "win64" fn get_key(
    this: This,
    flags: u32,
    kind: u32,
    extra: LPCWSTR,
    out: *mut HANDLE,
) -> HRESULT {
    query_key(current(this), flags, kind, extra.cast(), out, true)
}

unsafe extern "win64" fn get_data(
    this: This,
    _flags: u32,
    kind: u32,
    extra: LPCWSTR,
    out: LPVOID,
    size: *mut u32,
) -> HRESULT {
    let data = current(this).and_then(|assoc| {
        let root = assoc.root()?;
        match kind {
            5 => root.data("EditFlags"),
            6 => root.data(input(extra.cast(), true)?.as_deref().ok_or(E_INVALIDARG)?),
            _ => {
                log::warn!("IQueryAssociations::GetData unsupported ASSOCDATA {kind}");
                Err(E_NOTIMPL)
            }
        }
    });
    let bytes = match data {
        Ok(bytes) => bytes,
        Err(hr) => return hr,
    };
    if size.is_null() {
        return if out.is_null() { S_OK } else { E_POINTER };
    }
    if !accessible(size, 1, true) {
        return E_POINTER;
    }
    let len = bytes.len() as u32;
    if out.is_null() {
        size.write_unaligned(len);
        return S_FALSE;
    }
    let cap = size.read_unaligned();
    size.write_unaligned(len);
    if cap < len || !accessible(out.cast::<u8>(), bytes.len(), true) {
        return E_POINTER;
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), out.cast(), bytes.len());
    S_OK
}

unsafe extern "win64" fn get_enum(
    _this: This,
    flags: u32,
    kind: u32,
    _extra: LPCWSTR,
    _iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if !accessible(out, 1, true) {
        return E_POINTER;
    }
    write_null_out(out);
    // Shlwapi.h declares only ASSOCENUM_NONE. Microsoft documents
    // IQueryAssociations::GetEnum itself as unimplemented on Windows.
    if kind != 0 {
        return E_INVALIDARG;
    }
    log::warn!("IQueryAssociations::GetEnum has no supported enumeration (flags={flags:#x})");
    E_NOTIMPL
}

fn new_query() -> This {
    static VT: OnceLock<[usize; 8]> = OnceLock::new();
    let vtable = VT.get_or_init(|| {
        [
            query_interface as *const () as usize,
            com_add_ref::<Query> as *const () as usize,
            com_release::<Query> as *const () as usize,
            init as *const () as usize,
            get_string as *const () as usize,
            get_key as *const () as usize,
            get_data as *const () as usize,
            get_enum as *const () as usize,
        ]
    });
    unsafe { register_host_vtable(IID_QUERY, vtable.as_ptr(), vtable.len()) };
    ComObj::new(vtable.as_ptr(), Query::default())
}

pub(in crate::misc) fn is_class(clsid: &Guid) -> bool {
    *clsid == CLSID_QUERY || *clsid == registration::CLSID
}

pub(in crate::misc) unsafe fn create_instance(
    clsid: &Guid,
    iid: &Guid,
    outer: *mut c_void,
    out: *mut *mut c_void,
) -> Option<HRESULT> {
    if !is_class(clsid) {
        return None;
    }
    if !accessible(out, 1, true) {
        return Some(E_POINTER);
    }
    write_null_out(out);
    if !outer.is_null() {
        return Some(CLASS_E_NOAGGREGATION);
    }
    if *clsid == registration::CLSID {
        return Some(registration::create(iid, out));
    }
    if *iid != IID_QUERY && *iid != IID_IUnknown {
        return Some(E_NOINTERFACE);
    }
    out.write_unaligned(new_query().cast());
    Some(S_OK)
}

// AssocCreate's first parameter is CLSID by value. Win64 passes a 16-byte
// aggregate indirectly in RCX, so do not pass a Darwin aggregate here.
pub unsafe extern "win64" fn AssocCreate(
    clsid: *const Guid,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    if !accessible(out, 1, true) {
        return E_POINTER;
    }
    write_null_out(out);
    if !accessible(clsid, 1, false) || !accessible(iid, 1, false) {
        return E_POINTER;
    }
    if read_guid(clsid) != Some(CLSID_QUERY) {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    let Some(request) = read_guid(iid) else {
        return E_POINTER;
    };
    create_instance(&CLSID_QUERY, &request, null_mut(), out).unwrap_or(CLASS_E_CLASSNOTAVAILABLE)
}

// The pinned SHLWAPI.196 identifies an ANSI extension. Only the
// default-verb form has enough information to resolve an association.
pub(super) unsafe extern "win64" fn SHVerbExistsNA(
    name: LPCSTR,
    first: LPVOID,
    second: LPVOID,
    flags: u32,
) -> i32 {
    if !first.is_null() || !second.is_null() || flags != 0 {
        log::warn!("SHVerbExistsNA: opaque verb query arguments are unsupported");
        return 0;
    }
    let Ok(Some(name)) = input(name, false) else {
        return 0;
    };
    if !valid_component(&name) {
        return 0;
    }
    Association::by_name(0, &name)
        .and_then(|association| association.verb(None))
        .is_ok() as i32
}

fn known_unsafe_type(name: &str) -> bool {
    // Include the documented executable ProgID even in a fresh guest with
    // no file classes registered. PathIsExe shares the shell extension set.
    matches!(
        name.to_ascii_lowercase().as_str(),
        "exefile"
            | "comfile"
            | "batfile"
            | "cmdfile"
            | "scrfile"
            | "piffile"
            | "lnkfile"
            | "msifile"
            | "regfile"
            | "vbsfile"
            | "jsfile"
            | "htafile"
            | "wshfile"
            | "wsffile"
            | ".lnk"
            | ".msi"
            | ".msp"
            | ".reg"
            | ".vbs"
            | ".vbe"
            | ".js"
            | ".jse"
            | ".hta"
            | ".wsh"
            | ".wsf"
            | ".cpl"
            | ".msc"
            | ".ps1"
    ) || (name.starts_with('.')
        && unsafe { crate::misc::shell32::PathIsExe(to_wide_z(name).as_ptr()) } != FALSE)
}

fn always_unsafe(key: &Key) -> bool {
    const FTA_ALWAYS_UNSAFE: u32 = 0x0002_0000;
    let mut flags = 0u32;
    let mut len = 4;
    let mut ty = 0;
    let status = unsafe {
        reg::RegQueryValueExW(
            key.raw(),
            to_wide_z("EditFlags").as_ptr(),
            null_mut(),
            &mut ty,
            (&raw mut flags).cast(),
            &mut len,
        )
    };
    status == 0 && matches!(ty, 3 | 4) && len == 4 && flags & FTA_ALWAYS_UNSAFE != 0
}

pub unsafe extern "win64" fn AssocIsDangerous(name: LPCWSTR) -> BOOL {
    let Ok(Some(name)) = input(name.cast(), true) else {
        return FALSE;
    };
    if !valid_component(&name) {
        return FALSE;
    }
    if known_unsafe_type(&name) {
        return TRUE;
    }
    let Ok(association) = Association::by_name(0, &name) else {
        return FALSE;
    };
    (association.progid.as_deref().is_some_and(known_unsafe_type)
        || association.source.as_deref().is_some_and(always_unsafe)
        || association.class.as_deref().is_some_and(always_unsafe)) as BOOL
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_qi, com_call_release, com_call_slot_raw};

    // Only delete keys this test actually created. Avoid touching existing
    // registry entries, including any inherited machine or user association.
    #[derive(Default)]
    pub(super) struct Keys(Vec<(HANDLE, Vec<u16>)>);

    impl Drop for Keys {
        fn drop(&mut self) {
            for (base, name) in self.0.iter().rev() {
                unsafe { reg::RegDeleteTreeW(*base, name.as_ptr()) };
            }
        }
    }

    impl Keys {
        pub(super) unsafe fn create(&mut self, root: HANDLE, path: &str) -> Key {
            let name = to_wide_z(path);
            let mut raw = null_mut();
            let mut disposition = 0;
            assert_eq!(
                reg::RegCreateKeyExW(
                    root,
                    name.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    0xf003f,
                    null_mut(),
                    &mut raw,
                    &mut disposition,
                ),
                0
            );
            let key = Key(raw as usize);
            assert_eq!(disposition, 1, "refuse preexisting key {path}");
            self.0.push((root, name));
            key
        }

        pub(super) unsafe fn association(&mut self, ext: &str, progid: &str) -> Key {
            let source = self.create(HKCR, ext);
            put(&source, "", progid);
            put(&source, "Content Type", "application/x-shell-proof");
            let class = self.create(HKCR, progid);
            put(&class, "", "Shell test document");
            put(&class, "FriendlyTypeName", "Résumé");
            put(&class, "InfoTip", "Type;Name");
            let icon = self.create(HKCR, &format!(r"{progid}\DefaultIcon"));
            put(&icon, "", "example.dll,-42");
            let open = self.create(HKCR, &format!(r"{progid}\shell\open\command"));
            put(&open, "", r#""Q:\AssocTest\Editor Tool.exe" "%1""#);
            let edit = self.create(HKCR, &format!(r"{progid}\shell\edit\command"));
            put(&edit, "", r#"Q:\AssocTest\Editor Tool.exe /edit "%1""#);
            class
        }
    }

    pub(super) unsafe fn put(key: &Key, name: &str, text: &str) {
        let units = to_wide_z(text);
        assert_eq!(
            reg::RegSetValueExW(
                key.raw(),
                to_wide_z(name).as_ptr(),
                0,
                1,
                units.as_ptr().cast(),
                (units.len() * 2) as u32,
            ),
            0
        );
    }

    unsafe fn call(object: *mut c_void, slot: usize, args: &[u64]) -> HRESULT {
        com_call_slot_raw(object, slot, args).unwrap() as HRESULT
    }

    #[test]
    fn association_flags_and_default_verb_consult_guest_classes() {
        unsafe {
            let mut keys = Keys::default();
            let class = keys.association(".testflags_6e8", "Shell.TestFlags_6e8");
            let ext = to_wide_z(".testflags_6e8");
            let name = c".testflags_6e8".as_ptr().cast();
            assert_eq!(SHVerbExistsNA(name, null_mut(), null_mut(), 0), 1);
            assert_eq!(SHVerbExistsNA(name, null_mut(), null_mut(), 1), 0);
            assert_eq!(SHVerbExistsNA(null(), null_mut(), null_mut(), 0), 0);
            assert_eq!(AssocIsDangerous(null()), FALSE);
            assert_eq!(AssocIsDangerous(to_wide_z("EXEFILE").as_ptr()), TRUE);
            assert_eq!(AssocIsDangerous(to_wide_z(".ExE").as_ptr()), TRUE);
            assert_eq!(AssocIsDangerous(ext.as_ptr()), FALSE);
            for ty in [3, 4] {
                for (flags, want) in [(0x10000u32, FALSE), (0x30000, TRUE)] {
                    assert_eq!(
                        reg::RegSetValueExW(
                            class.raw(),
                            to_wide_z("EditFlags").as_ptr(),
                            0,
                            ty,
                            flags.to_le_bytes().as_ptr(),
                            4
                        ),
                        0
                    );
                    assert_eq!(AssocIsDangerous(ext.as_ptr()), want);
                }
            }
        }
    }

    #[test]
    fn association_resolution_and_packed_lengths() {
        for (name, pointer) in [
            ("AssocCreate", AssocCreate as *const ()),
            ("AssocQueryKeyA", AssocQueryKeyA as *const ()),
            ("AssocQueryKeyW", AssocQueryKeyW as *const ()),
            ("AssocQueryStringA", AssocQueryStringA as *const ()),
            ("AssocQueryStringW", AssocQueryStringW as *const ()),
            (
                "AssocQueryStringByKeyA",
                AssocQueryStringByKeyA as *const (),
            ),
            (
                "AssocQueryStringByKeyW",
                AssocQueryStringByKeyW as *const (),
            ),
        ] {
            assert_eq!(crate::lookup("shlwapi.dll", name), Some(pointer), "{name}");
        }
        unsafe {
            let mut fixture = Keys::default();
            let ext = ".shell-assoc-encoding";
            let progid = "Shell.AssocEncoding.1";
            let class = fixture.association(ext, progid);
            let mut storage = [0xa5u8; 42];
            let dst = storage.as_mut_ptr().add(1).cast::<u16>();
            let mut length = [0xa5u8; 6];
            let count = length.as_mut_ptr().add(1).cast::<u32>();
            let name = to_wide_z(ext);
            let query = |flags: u32, out: *mut u16| {
                AssocQueryStringW(flags, 3, name.as_ptr(), null(), out, count)
            };
            assert_eq!(query(0, null_mut()), S_FALSE);
            assert_eq!(count.read_unaligned(), 7);
            count.write_unaligned(2);
            assert_eq!(query(0, dst), SHORT_BUFFER);
            assert_eq!(count.read_unaligned(), 7);
            assert_eq!(&storage[..6], &[0xa5, b'R', 0, 0xe9, 0, 0xa5]);
            count.write_unaligned(1);
            assert_eq!(query(NO_TRUNCATE, dst), E_POINTER);
            assert_eq!(count.read_unaligned(), 7);
            assert_eq!(&storage[..6], &[0xa5, 0, 0, 0xe9, 0, 0xa5]);
            count.write_unaligned(20);
            assert_eq!(query(0, dst), S_OK);
            assert_eq!(count.read_unaligned(), 7);
            assert_eq!(crate::strings::from_wide(dst), "Résumé");
            assert_eq!(
                (storage[0], storage[15], length[0], length[5]),
                (0xa5, 0xa5, 0xa5, 0xa5)
            );
            count.write_unaligned(20);
            assert_eq!(
                AssocQueryStringByKeyA(0, 3, class.raw(), null(), dst.cast(), count),
                S_OK
            );
            assert_eq!(count.read_unaligned(), 9);
            assert_eq!(&storage[1..10], "Résumé\0".as_bytes());
            for (kind, expected) in [
                (11, "Type;Name"),
                (14, "application/x-shell-proof"),
                (15, "example.dll,-42"),
                (20, progid),
            ] {
                let mut out = [0u8; 64];
                let mut n = out.len() as u32;
                assert_eq!(
                    AssocQueryStringA(
                        0,
                        kind,
                        b".SHELL-assoc-encoding\0".as_ptr(),
                        null(),
                        out.as_mut_ptr(),
                        &mut n,
                    ),
                    S_OK
                );
                assert_eq!(n as usize, expected.len() + 1);
                assert_eq!(crate::strings::from_ansi(out.as_ptr()), expected);
            }
            // A fixed ProgID can contain dots. INIT_FOR_FILE must not
            // reinterpret the last suffix as an extension.
            assert_eq!(
                AssocQueryStringW(
                    FIXED_PROGID | 0x2000,
                    15,
                    to_wide_z(progid).as_ptr(),
                    null(),
                    null_mut(),
                    count,
                ),
                S_FALSE
            );
            assert_eq!(count.read_unaligned(), 16);
        }
    }

    #[test]
    fn association_reopened_key_and_com_data_lifetimes() {
        unsafe {
            let mut fixture = Keys::default();
            let ext = ".shell-assoc-com";
            let class = fixture.association(ext, "Shell.AssocCom.1");
            let edit_flags = 0x1008_0001u32;
            assert_eq!(
                reg::RegSetValueExW(
                    class.raw(),
                    to_wide_z("EditFlags").as_ptr(),
                    0,
                    4,
                    edit_flags.to_le_bytes().as_ptr(),
                    4,
                ),
                0
            );
            let mut object = null_mut();
            assert_eq!(
                AssocCreate(&Guid::ZERO, &IID_QUERY, &mut object),
                CLASS_E_CLASSNOTAVAILABLE
            );
            assert_eq!(
                AssocCreate(&CLSID_QUERY, &Guid::ZERO, &mut object),
                E_NOINTERFACE
            );
            assert_eq!(
                AssocCreate(&CLSID_QUERY, &IID_QUERY, null_mut()),
                E_INVALIDARG
            );
            assert_eq!(AssocCreate(&CLSID_QUERY, &IID_IUnknown, &mut object), S_OK);
            let mut qi = null_mut();
            assert_eq!(com_call_qi(object, &IID_QUERY, &mut qi), S_OK);
            assert_eq!(object, qi);
            assert_eq!(com_call_release(qi), 1);

            let mut key_bytes = [0xa5u8; 10];
            let result = key_bytes.as_mut_ptr().add(1).cast::<HANDLE>();
            assert_eq!(
                AssocQueryKeyA(0, 3, b".shell-assoc-com\0".as_ptr(), null(), result,),
                S_OK
            );
            let returned = result.read_unaligned();
            assert_ne!(returned, class.raw());
            assert_eq!(call(object, 3, &[0, 0, returned as u64, 0]), S_OK);
            assert_eq!(reg::RegCloseKey(returned), 0);
            drop(class);
            let mut count = 0u32;
            let n = std::ptr::addr_of_mut!(count) as u64;
            let mut data = [0xbbu8; 6];
            let dst = data.as_mut_ptr().add(1);
            assert_eq!(call(object, 6, &[0, 5, 0, 0, n]), S_FALSE);
            assert_eq!(count, 4);
            count = 3;
            assert_eq!(call(object, 6, &[0, 5, 0, dst as u64, n]), E_POINTER);
            assert_eq!(count, 4);
            assert_eq!(data, [0xbb; 6]);
            let value = to_wide_z("EditFlags");
            assert_eq!(
                call(object, 6, &[0, 6, value.as_ptr() as u64, dst as u64, n]),
                S_OK
            );
            assert_eq!(dst.cast::<u32>().read_unaligned(), edit_flags);
            assert_eq!((data[0], data[5]), (0xbb, 0xbb));
            assert_eq!(call(object, 6, &[0, 1, 0, 0, n]), E_NOTIMPL);
            assert_eq!(call(object, 7, &[0, 0, 0, 0, result as u64]), E_NOTIMPL);
            assert!(result.read_unaligned().is_null());
            assert_eq!(call(object, 7, &[0, 1, 0, 0, result as u64]), E_INVALIDARG);
            assert_eq!(call(object, 7, &[0, 0, 0, 0, 0]), E_POINTER);
            assert_eq!(call(object, 5, &[0, 1, 0, result as u64]), S_OK);
            assert_eq!((key_bytes[0], key_bytes[9]), (0xa5, 0xa5));
            let second = result.read_unaligned();
            assert_eq!(call(object, 3, &[0, 0, 0, 0]), E_INVALIDARG);
            assert_eq!(call(object, 4, &[0, 15, 0, 0, n]), NO_ASSOCIATION);
            let missing = to_wide_z(".shell-assoc-unregistered");
            assert_eq!(call(object, 3, &[0, missing.as_ptr() as u64, 0, 0]), S_OK);
            assert_eq!(call(object, 4, &[0, 2, 0, 0, n]), NO_ASSOCIATION);
            assert_eq!(com_call_release(object), 0);
            let mut buf = [0u16; 128];
            count = buf.len() as u32;
            assert_eq!(
                AssocQueryStringByKeyW(0, 15, second, null(), buf.as_mut_ptr(), &mut count,),
                S_OK
            );
            assert_eq!(crate::strings::from_wide(buf.as_ptr()), "example.dll,-42");
            assert_eq!(reg::RegCloseKey(second), 0);
        }
    }

    #[test]
    fn server_lookup_uses_a_single_registry_value_and_guest_image() {
        let target: unsafe extern "win64" fn(*const u8) -> HMODULE = SHPinDllOfCLSID;
        assert_eq!(
            crate::lookup_ordinal("shlwapi.dll", 236),
            Some(target as *const ())
        );
        assert_eq!(crate::lookup("shlwapi.dll", "SHPinDllOfCLSID"), None);
        assert_eq!(crate::lookup("shlwapi.dll", "#236"), None);
        unsafe {
            assert!(target(null()).is_null());
            assert!(target(1usize as *const u8).is_null());
            let mut keys = Keys::default();
            let id = "{02AA12FE-06C6-482E-9026-2865DF59548D}";
            let class_path = format!(r"CLSID\{id}");
            keys.create(HKCR, &class_path);
            let server = keys.create(HKCR, &format!(r"{class_path}\InprocServer32"));
            for invalid in [
                "",
                ".",
                "..",
                r"\\server\lib.dll",
                r"C:\..\lib.dll",
                r#""C:\lib.dll" -arg"#,
                r"C:\lib.dll:stream",
                "shell32.dll\0x",
            ] {
                put(&server, "", invalid);
                assert!(server_image(id).is_err(), "{invalid:?}");
            }
            put(&server, "", "shell32.dll");
            assert_eq!(server_image(id).as_deref(), Ok("shell32.dll"));
            let dir =
                std::env::temp_dir().join(format!("port-assoc-server-{}", std::process::id()));
            std::fs::create_dir(&dir).unwrap();
            let _mount = crate::path::tests::scoped_mount_for_test(r"Q:\AssocServer", &dir);
            let registered = r"Q:\AssocServer\Fixture.dll";
            put(&server, "", registered);
            assert!(server_image(id).is_err());
            std::fs::write(dir.join("Fixture.dll"), b"fixture").unwrap();
            assert_eq!(server_image(id).as_deref(), Ok(registered));
            std::fs::remove_file(dir.join("Fixture.dll")).unwrap();
            std::fs::remove_dir(&dir).unwrap();
        }
    }

    #[test]
    fn association_executable_search_and_failure_results() {
        unsafe {
            let mut keys = Keys::default();
            let ext = ".shell-assoc-path";
            keys.association(ext, "Shell.AssocPath.1");
            let dir = std::env::temp_dir().join(format!("port-shell-assoc-{}", std::process::id()));
            std::fs::create_dir(&dir).unwrap();
            let _mount = crate::path::tests::scoped_mount_for_test(r"Q:\AssocTest", &dir);
            std::fs::write(dir.join("Editor Tool.exe"), b"test fixture").unwrap();
            let name = to_wide_z(ext);
            let mut out = [0u16; 260];
            let mut count = 0;
            for (verb, kind, expected) in [
                ("open", 1, r#""Q:\AssocTest\Editor Tool.exe" "%1""#),
                ("edit", 2, r"Q:\AssocTest\Editor Tool.exe"),
                ("open", 2, r"Q:\AssocTest\Editor Tool.exe"),
                ("open", 4, "Editor Tool"),
            ] {
                count = out.len() as u32;
                assert_eq!(
                    AssocQueryStringW(
                        VERIFY,
                        kind,
                        name.as_ptr(),
                        to_wide_z(verb).as_ptr(),
                        out.as_mut_ptr(),
                        &mut count,
                    ),
                    S_OK
                );
                assert_eq!(crate::strings::from_wide(out.as_ptr()), expected);
                assert_eq!(count as usize, expected.encode_utf16().count() + 1);
            }
            std::fs::remove_file(dir.join("Editor Tool.exe")).unwrap();
            std::fs::remove_dir(&dir).unwrap();
            let mut key = null_mut();
            assert_eq!(
                AssocQueryKeyW(
                    0,
                    3,
                    to_wide_z(".no-match-assoc").as_ptr(),
                    null(),
                    &mut key,
                ),
                NO_ASSOCIATION
            );
            assert!(key.is_null());
            let query = |flags, kind, name, count| {
                AssocQueryStringW(flags, kind, name, null(), null_mut(), count)
            };
            assert_eq!(query(VERIFY, 1, name.as_ptr(), &mut count), FILE_NOT_FOUND);
            assert_eq!(query(0, 1, name.as_ptr(), &mut count), S_FALSE);
            assert_eq!(query(0, 2, null(), &mut count), E_INVALIDARG);
            assert_eq!(query(0, 2, name.as_ptr(), null_mut()), E_UNEXPECTED);
            assert_eq!(query(0, 2, 1usize as LPCWSTR, &mut count), E_INVALIDARG);
            assert_eq!(query(0, 22, name.as_ptr(), &mut count), E_NOTIMPL);
            assert_eq!(query(0x10000, 1, name.as_ptr(), &mut count), E_NOTIMPL);
        }
    }
}
