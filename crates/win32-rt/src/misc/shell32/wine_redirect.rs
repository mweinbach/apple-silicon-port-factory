//! Redirected folders from Wine 12.0-rc2 dlls/shell32/shellpath.c
//! (CSIDL_Data, _SHGetUserShellFolderPath, SHGetFolderPathAndSubDirW).
//! Copyright 1998, 1999, 2000 Juergen Schmied and 2004 Juan Lang.
//! Folder GUIDs from include/knownfolders.h, Copyright 2010 Hans Leidekker
//! for CodeWeavers. SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! Read only explicitly configured folder locations for the current guest
//! user. Unset locations, other tokens, fixed folders and default-path
//! requests stay with the caller's normal folder resolver.

use super::wine_paths::{local_component, local_mount, valid_mutation_path};
use super::{hresult_from_win32, notify, ERROR_FILENAME_EXCED_RANGE, MAX_PATH_CHARS};
use crate::advapi32 as reg;
use crate::kernel32::file;
use crate::strings::to_wide_z;
use crate::types::*;
use std::ffi::CString;
use std::fs::File;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf};
use std::ptr::null_mut;

const HKCU: HANDLE = 0x8000_0001usize as HANDLE;
const HKLM: HANDLE = 0x8000_0002usize as HANDLE;
const USER_SHELL_FOLDERS: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Explorer\User Shell Folders";
const DEFAULT_PATH: DWORD = 0x0400;
const DONT_VERIFY: DWORD = 0x4000;
const CREATE: DWORD = 0x8000;
const DENIED: HRESULT = hresult_from_win32(err::ERROR_ACCESS_DENIED);
const MISSING: HRESULT = hresult_from_win32(err::ERROR_PATH_NOT_FOUND);
const INVALID_NAME: HRESULT = hresult_from_win32(err::ERROR_INVALID_NAME);
const BAD_DATA: HRESULT = hresult_from_win32(err::ERROR_INVALID_DATA);
const NOT_DIRECTORY: HRESULT = hresult_from_win32(267);
const TOO_LONG: HRESULT = hresult_from_win32(ERROR_FILENAME_EXCED_RANGE);

struct Folder {
    id: Option<u8>,
    key: &'static str,
    guid: &'static str,
    common: bool,
}

const fn user(id: u8, key: &'static str, guid: &'static str) -> Folder {
    Folder {
        id: Some(id),
        key,
        guid,
        common: false,
    }
}

const fn common(id: u8, key: &'static str, guid: &'static str) -> Folder {
    Folder {
        common: true,
        ..user(id, key, guid)
    }
}

// User folders without a legacy registry name use their GUID as the value
// name. Their internal Wine array indices are not public CSIDL numbers.
const fn modern(guid: &'static str) -> Folder {
    Folder {
        id: None,
        key: guid,
        guid,
        common: false,
    }
}

const DOWNLOADS: &str = "{374DE290-123F-4565-9164-39C4925E467B}";
const LOCAL_LOW: &str = "{A520A1A4-1780-4FF6-BD18-167343C5AF16}";
const SAVED_GAMES: &str = "{4C5C32FF-BB9D-43B0-B5B4-2D72E54EAAA4}";
#[rustfmt::skip]
const FOLDERS: &[Folder] = &[
    user(0x02, "Programs", "{A77F5D77-2E2B-44C3-A6A2-ABA601054A51}"),
    user(0x05, "Personal", "{FDD39AD0-238F-46AF-ADB4-6C85480369C7}"),
    user(0x06, "Favorites", "{1777F761-68AD-4D8A-87BD-30B759FA33DD}"),
    user(0x07, "StartUp", "{B97D20BB-F46A-4C97-BA10-5E3608430854}"),
    user(0x08, "Recent", "{AE50C081-EBD2-438A-8655-8A092E34987A}"),
    user(0x09, "SendTo", "{8983036C-27C0-404B-8F08-102D10DCFD74}"),
    user(0x0b, "Start Menu", "{625B53C3-AB48-4EC1-BA1F-A1EF4146FC19}"),
    user(0x0d, "My Music", "{4BD8D571-6D19-48D3-BE97-422220080E43}"),
    user(0x0e, "My Videos", "{18989B1D-99B5-455B-841C-AB7C74E4DDFC}"),
    user(0x10, "Desktop", "{B4BFCC3A-DB2C-424C-B029-7FE99A87C641}"),
    user(0x15, "Templates", "{A63293E8-664E-48DB-A079-DF759E0509F7}"),
    common(0x16, "Common Start Menu", "{A4115719-D62E-491D-AA7C-E74B8BE3B067}"),
    common(0x17, "Common Programs", "{0139D44E-6AFE-49F2-8690-3DAFCAE6FFB8}"),
    common(0x18, "Common StartUp", "{82A5EA35-D9CD-47C5-9629-E15D2F714E6E}"),
    common(0x19, "Common Desktop", "{C4AA340D-F20F-4863-AFEF-F87EF2E6BA25}"),
    user(0x1a, "AppData", "{3EB685DB-65F9-4CF6-A03A-E3EF65729F3D}"),
    user(0x1c, "Local AppData", "{F1B32785-6FBA-4FCF-9D55-7B8E7F157091}"),
    user(0x20, "Cache", "{352481E8-33BE-4251-BA85-6007CAEDCF9D}"),
    user(0x21, "Cookies", "{2B0F765D-C0E9-4171-908E-08A611B84FF6}"),
    user(0x22, "History", "{D9DC8A3B-B784-432E-A781-5A1130A75963}"),
    user(0x27, "My Pictures", "{33E28130-4E1E-4676-835A-98395C3BC3BB}"),
    common(0x2d, "Common Templates", "{B94237E7-57AC-4347-9151-B08C6C32D1F7}"),
    common(0x2e, "Common Documents", "{ED4824AF-DCE4-45A8-81E2-FC7965083634}"),
    common(0x2f, "Common Administrative Tools", "{D0384E7D-BAC3-4797-8F14-CBA229B392B5}"),
    user(0x30, "Administrative Tools", "{724EF170-A42D-4FEF-9F26-B60E846FBA4F}"),
    common(0x35, "CommonMusic", "{3214FAB5-9757-4298-BB61-92A9DEAA44FF}"),
    common(0x36, "CommonPictures", "{B6EBFB86-6907-413C-9AF7-4FC2ABF07CC5}"),
    common(0x37, "CommonVideo", "{2400183A-6185-49FB-A2D8-4A392A602BA3}"),
    user(0x3b, "CD Burning", "{9E52AB10-F80D-49DF-ACB8-4330F5687855}"),
    modern("{56784854-C6CB-462B-8169-88E350ACB882}"), // Contacts
    modern(DOWNLOADS), // Downloads
    modern("{BFB9D5E0-C6A9-404C-B2B2-AE6DB6AF4968}"), // Links
    modern(LOCAL_LOW), // LocalAppDataLow
    modern("{DE92C1C7-837F-4F69-A3BB-86E631204A23}"), // Playlists
    modern(SAVED_GAMES), // SavedGames
    modern("{7D1D3A04-DEBB-4115-95CF-2F29DA2920DA}"), // SavedSearches
    modern("{B7BEDE81-DF94-4682-A7D8-57A52620B86F}"), // Screenshots
];

fn local_path(base: &str, sub: &str) -> Result<String, HRESULT> {
    let base = base.replace('/', "\\");
    let sub = sub.replace('/', "\\");
    let bytes = base.as_bytes();
    if bytes.len() < 3
        || !bytes[0].is_ascii_alphabetic()
        || bytes[1..3] != *b":\\"
        || sub.starts_with(r"\\")
    {
        return Err(INVALID_NAME);
    }
    for part in base[3..].split('\\').chain(sub.split('\\')) {
        if part == ".." {
            return Err(DENIED);
        }
        if !part.is_empty() && part != "." && (part.contains('%') || !local_component(part)) {
            return Err(INVALID_NAME);
        }
    }
    let base = crate::path::normalize(&base);
    let full = if sub.is_empty() {
        base
    } else {
        let full = crate::path::normalize(&format!(r"{base}\{sub}"));
        if local_mount(&full).map_err(hresult_from_win32)?
            != local_mount(&base).map_err(hresult_from_win32)?
        {
            return Err(DENIED);
        }
        full
    };
    if full.encode_utf16().count() >= MAX_PATH_CHARS {
        return Err(TOO_LONG);
    }
    Ok(full)
}

fn io_error(error: io::Error) -> HRESULT {
    match error.raw_os_error() {
        Some(libc::ENOENT) => MISSING,
        Some(libc::ELOOP | libc::ENOTDIR) => DENIED,
        Some(libc::ENAMETOOLONG) => TOO_LONG,
        _ => hresult_from_win32(super::io_err_win32(&error) as DWORD),
    }
}

// An override is data, never a direct host path. The mount is chosen by the
// VFS. Check every component before creating anything, including an absent
// protected descendant below missing, otherwise writable parents.
struct Directory {
    mount: (String, PathBuf),
    relative: PathBuf,
    root: File,
    canonical: PathBuf,
}

impl Directory {
    const FLAGS: i32 = libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;

    fn check(guest: &str, flags: DWORD) -> Result<Option<Self>, HRESULT> {
        let mount = local_mount(guest).map_err(hresult_from_win32)?;
        let host = file::host_path(guest).map_err(hresult_from_win32)?;
        let relative = host
            .strip_prefix(&mount.1)
            .map_err(|_| DENIED)?
            .to_path_buf();
        let mut current = mount.1.clone();
        let mut missing = false;
        for part in relative.components() {
            let Component::Normal(name) = part else {
                return Err(DENIED);
            };
            current.push(name);
            match current.symlink_metadata() {
                Ok(meta) if meta.is_symlink() => return Err(DENIED),
                Ok(meta) if !meta.is_dir() => return Err(NOT_DIRECTORY),
                Ok(_) => (),
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    missing = true;
                    if flags & (CREATE | DONT_VERIFY) == CREATE
                        && crate::path::is_protected_host_open_for_write(&current)
                    {
                        return Err(DENIED);
                    }
                }
                Err(error) => return Err(io_error(error)),
            }
        }
        if !missing || flags & DONT_VERIFY != 0 {
            return Ok(None);
        }
        if flags & CREATE == 0 {
            return Err(MISSING);
        }
        let root = File::options()
            .read(true)
            .custom_flags(Self::FLAGS)
            .open(&mount.1)
            .map_err(io_error)?;
        let canonical = mount.1.canonicalize().map_err(io_error)?;
        if canonical.parent().is_none() {
            return Err(DENIED);
        }
        Ok(Some(Self {
            mount,
            relative,
            root,
            canonical,
        }))
    }

    // Refuse a changed mount or a renamed parent. The descriptor-relative
    // open and mkdir calls below also prevent replacement symlinks from
    // redirecting a creation after its initial path check.
    fn same_directory(&self, dir: &File, path: &Path) -> Result<(), HRESULT> {
        let held = dir.metadata().map_err(io_error)?;
        let live = path.symlink_metadata().map_err(io_error)?;
        if !live.is_dir()
            || (held.dev(), held.ino()) != (live.dev(), live.ino())
            || !path
                .canonicalize()
                .map_err(io_error)?
                .starts_with(&self.canonical)
        {
            return Err(DENIED);
        }
        Ok(())
    }

    fn create(&self, guest: &str) -> Result<(), HRESULT> {
        let mut path = self.mount.1.clone();
        let mut dir = self.root.try_clone().map_err(io_error)?;
        self.same_directory(&dir, &path)?;
        for part in self.relative.components() {
            let Component::Normal(name) = part else {
                return Err(DENIED);
            };
            let name = CString::new(name.as_bytes()).map_err(|_| INVALID_NAME)?;
            let open = || {
                let fd = unsafe {
                    libc::openat(dir.as_raw_fd(), name.as_ptr(), Self::FLAGS | libc::O_RDONLY)
                };
                if fd < 0 {
                    Err(io::Error::last_os_error())
                } else {
                    Ok(unsafe { File::from_raw_fd(fd) })
                }
            };
            let mut created = false;
            let next = path.join(part);
            let child = match open() {
                Ok(child) => child,
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    self.same_directory(&dir, &path)?;
                    if local_mount(guest).map_err(hresult_from_win32)? != self.mount
                        || crate::path::is_protected_host_open_for_write(&next)
                    {
                        return Err(DENIED);
                    }
                    let status = unsafe { libc::mkdirat(dir.as_raw_fd(), name.as_ptr(), 0o777) };
                    if status == 0 {
                        created = true;
                    } else {
                        let error = io::Error::last_os_error();
                        if error.kind() != io::ErrorKind::AlreadyExists {
                            return Err(io_error(error));
                        }
                    }
                    open().map_err(io_error)?
                }
                Err(error) => return Err(io_error(error)),
            };
            self.same_directory(&child, &next)?;
            dir = child;
            path = next;
            if created {
                notify::created(&path, true);
            }
        }
        if local_mount(guest).map_err(hresult_from_win32)? != self.mount {
            return Err(DENIED);
        }
        self.same_directory(&dir, &path)
    }
}

// Query the original bytes before expansion. RegGetValue normalizes malformed
// strings, which could turn a broken value into a different creation target.
fn registered(root: HANDLE, name: &str) -> Result<Option<String>, HRESULT> {
    const REG_SZ: DWORD = 1;
    const REG_EXPAND_SZ: DWORD = 2;
    let mut data = [0u16; MAX_PATH_CHARS];
    let mut bytes = (data.len() * 2) as DWORD;
    let mut kind = 0;
    let mut key = null_mut();
    let status = unsafe {
        let status = reg::RegOpenKeyExW(
            root,
            to_wide_z(USER_SHELL_FOLDERS).as_ptr(),
            0,
            1, // KEY_QUERY_VALUE
            &mut key,
        );
        if status != err::ERROR_SUCCESS {
            status
        } else {
            let status = reg::RegQueryValueExW(
                key,
                to_wide_z(name).as_ptr(),
                null_mut(),
                &mut kind,
                data.as_mut_ptr().cast(),
                &mut bytes,
            );
            reg::RegCloseKey(key);
            status
        }
    };
    match status {
        err::ERROR_FILE_NOT_FOUND | err::ERROR_PATH_NOT_FOUND => return Ok(None),
        err::ERROR_MORE_DATA => return Err(TOO_LONG),
        err::ERROR_SUCCESS => (),
        code => return Err(hresult_from_win32(code)),
    }
    if !matches!(kind, REG_SZ | REG_EXPAND_SZ) {
        return Ok(None);
    }
    if bytes % 2 != 0 {
        return Err(BAD_DATA);
    }
    let units = data.get(..bytes as usize / 2).ok_or(BAD_DATA)?;
    let end = units.iter().position(|&u| u == 0).unwrap_or(units.len());
    if units[end..].iter().any(|&u| u != 0) {
        return Err(BAD_DATA);
    }
    let value = String::from_utf16(&units[..end]).map_err(|_| BAD_DATA)?;
    Ok(Some(if kind == REG_EXPAND_SZ {
        crate::kernel32::process::expand_env(&value)
    } else {
        value
    }))
}

fn resolve(folder: &Folder, flags: DWORD, sub: &str) -> Result<Option<String>, HRESULT> {
    let mut base = if folder.common {
        None
    } else {
        registered(HKCU, folder.key)?
    };
    if base.is_none() {
        base = registered(HKLM, folder.key)?;
    }
    let Some(base) = base else { return Ok(None) };
    resolve_location(&base, sub, flags).map(Some)
}

fn ensure_directory(path: &str, flags: DWORD) -> Result<(), HRESULT> {
    if let Some(plan) = Directory::check(path, flags)? {
        plan.create(path)?;
    }
    Ok(())
}

fn resolve_location(base: &str, sub: &str, flags: DWORD) -> Result<String, HRESULT> {
    let path = local_path(base, sub)?;
    ensure_directory(&path, flags)?;
    Ok(path)
}

/// SHPathPrepareForWrite also accepts explicit mounted UNC shares. The caller
/// checked for a missing leaf. A regular file at an intermediate component
/// makes the requested directory unreachable.
pub(in crate::misc) fn prepare_directory(path: &str) -> Result<(), HRESULT> {
    let path = crate::path::absolute(path);
    if path.encode_utf16().count() >= MAX_PATH_CHARS {
        return Err(TOO_LONG);
    }
    if !valid_mutation_path(&path) {
        return Err(INVALID_NAME);
    }
    match ensure_directory(&path, CREATE) {
        Err(NOT_DIRECTORY) => Err(MISSING),
        result => result,
    }
}

/// The caller already checked for redirects. Apply the same suffix and
/// directory safeguards when CREATE is requested for a built-in location.
pub(super) fn create_default(base: &str, sub: &str, flags: DWORD) -> Result<String, HRESULT> {
    resolve_location(base, sub, flags)
}

/// None selects the built-in path. A configured but inaccessible location
/// reports an error and must never fall through to an unrelated folder.
pub(super) fn csidl(
    id: i32,
    token: HANDLE,
    flags: DWORD,
    sub: &str,
) -> Result<Option<String>, HRESULT> {
    if !token.is_null() || flags != 0 || !(0..=0xffff).contains(&id) {
        return Ok(None);
    }
    let id_low = match id as u8 {
        0 => 0x10, // CSIDL_DESKTOP and CSIDL_DESKTOPDIRECTORY
        n => n,
    };
    let Some(folder) = FOLDERS.iter().find(|f| f.id == Some(id_low)) else {
        return Ok(None);
    };
    resolve(folder, id as DWORD, sub)
}

pub(super) fn known(guid: &str, token: HANDLE, flags: DWORD) -> Result<Option<String>, HRESULT> {
    if !token.is_null() || flags & DEFAULT_PATH != 0 {
        return Ok(None);
    }
    let Some(folder) = FOLDERS.iter().find(|f| f.guid.eq_ignore_ascii_case(guid)) else {
        return Ok(None);
    };
    resolve(folder, flags, "")
}

pub(super) fn named(name: &str) -> Result<Option<String>, HRESULT> {
    let key = match name.trim().to_ascii_lowercase().as_str() {
        "desktop" => "Desktop",
        "personal" | "my documents" | "documents" => "Personal",
        "local appdata" | "localappdata" => "Local AppData",
        "localappdatalow" | "locallow" => LOCAL_LOW,
        "appdata" | "roamingappdata" | "roaming appdata" => "AppData",
        "savedgames" | "saved games" => SAVED_GAMES,
        "downloads" => DOWNLOADS,
        "pictures" | "my pictures" => "My Pictures",
        "music" | "my music" => "My Music",
        "videos" | "my video" | "my videos" => "My Videos",
        "favorites" => "Favorites",
        "common documents" | "publicdocuments" => "Common Documents",
        "common desktop" | "publicdesktop" => "Common Desktop",
        "startup" => "StartUp",
        _ => return Ok(None),
    };
    let Some(folder) = FOLDERS.iter().find(|f| f.key == key) else {
        return Ok(None);
    };
    resolve(folder, 0, "")
}

// Windows.Storage's redirect setters share the lookup table and path checks
// with SHGetFolderPath and SHGetKnownFolderPath. Only the active guest's
// registry is writable. No contents are moved and no directory is created.
pub(super) fn set_user_location(
    csidl: Option<u8>,
    id: Option<&str>,
    token: HANDLE,
    path: &str,
    literal: bool,
) -> Result<(), HRESULT> {
    if !token.is_null() {
        return Err(DENIED);
    }
    let folder = FOLDERS
        .iter()
        .find(|f| {
            csidl.is_some_and(|n| f.id == Some(n))
                || id.is_some_and(|key| key.eq_ignore_ascii_case(f.guid))
        })
        .ok_or(E_INVALIDARG)?;
    if folder.common {
        return Err(DENIED);
    }
    if path.is_empty() || path.contains('%') {
        return Err(E_INVALIDARG);
    }
    let full = resolve_location(path, "", 0)?;
    let host = super::wine_paths::checked_host(&full, false).map_err(hresult_from_win32)?;
    if crate::path::is_protected_host_open_for_write(&host) {
        return Err(DENIED);
    }
    let mut encoded = to_wide_z(path);
    let mut kind = 1; // REG_SZ
    if !literal {
        let mut output = [0; MAX_PATH_CHARS];
        let converted = unsafe {
            crate::misc::shlwapi::PathUnExpandEnvStringsW(
                encoded.as_ptr(),
                output.as_mut_ptr(),
                output.len() as u32,
            )
        };
        if converted != FALSE {
            let value = unsafe { crate::strings::from_wide(output.as_ptr()) };
            if crate::kernel32::process::expand_env(&value).eq_ignore_ascii_case(path) {
                encoded = to_wide_z(&value);
                kind = 2; // REG_EXPAND_SZ
            }
        }
    }
    let result = unsafe {
        reg::RegSetKeyValueW(
            HKCU,
            to_wide_z(USER_SHELL_FOLDERS).as_ptr(),
            to_wide_z(folder.key).as_ptr(),
            kind,
            encoded.as_ptr().cast(),
            (encoded.len() * 2) as u32,
        )
    };
    if result != 0 {
        return Err(hresult_from_win32(result));
    }
    Ok(())
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use std::fs;

    const HKU: HANDLE = 0x8000_0003usize as HANDLE;
    const DOCS: &str = "{FDD39AD0-238F-46AF-ADB4-6C85480369C7}";
    const PRESET: &str = r"Q:\FolderRedirect\preset";
    const USER: &str = r"Q:\FolderRedirect\current";

    fn nonce() -> u128 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    }

    // The isolated guest roots exist only for one serial test.
    pub(in crate::misc::shell32) struct Hive(HANDLE, Vec<u16>);

    impl Hive {
        pub(in crate::misc::shell32) fn isolated(root: HANDLE) -> Self {
            Self::with_options(root, 0)
        }

        pub(in crate::misc::shell32) fn with_options(root: HANDLE, options: DWORD) -> Self {
            let name = to_wide_z(&format!("FolderRedirect_{:x}_{}", root as usize, nonce()));
            let mut key = null_mut();
            let mut disp = 0;
            unsafe {
                assert_eq!(
                    reg::RegCreateKeyExW(
                        HKU,
                        name.as_ptr(),
                        0,
                        null_mut(),
                        options,
                        0xf003f,
                        null_mut(),
                        &mut key,
                        &mut disp
                    ),
                    0
                );
                assert_eq!(disp, 1);
                let state = Self(root, name);
                assert_eq!(reg::RegOverridePredefKey(root, key), 0);
                assert_eq!(reg::RegCloseKey(key), 0);
                state
            }
        }

        pub(in crate::misc::shell32) fn set(&self, key: &str, value: &str) {
            let bytes: Vec<u8> = to_wide_z(value)
                .into_iter()
                .flat_map(u16::to_le_bytes)
                .collect();
            self.raw(key, 1, &bytes);
        }

        fn raw(&self, key: &str, kind: DWORD, data: &[u8]) {
            unsafe {
                assert_eq!(
                    reg::RegSetKeyValueW(
                        self.0,
                        to_wide_z(USER_SHELL_FOLDERS).as_ptr(),
                        to_wide_z(key).as_ptr(),
                        kind,
                        data.as_ptr().cast(),
                        data.len() as DWORD,
                    ),
                    0
                );
            }
        }
    }

    impl Drop for Hive {
        fn drop(&mut self) {
            unsafe {
                reg::RegOverridePredefKey(self.0, null_mut());
                reg::RegDeleteTreeW(HKU, self.1.as_ptr());
            }
        }
    }

    struct Fixture {
        root: PathBuf,
        _mount: crate::path::tests::ScopedMountGuard,
        user: Hive,
        machine: Hive,
    }

    impl Fixture {
        fn new() -> Self {
            let root = std::env::temp_dir().join(format!(
                "pf_redirect_{}_{}",
                std::process::id(),
                nonce()
            ));
            fs::create_dir(&root).unwrap();
            fs::create_dir(root.join("current")).unwrap();
            fs::create_dir(root.join("preset")).unwrap();
            let mount = crate::path::tests::scoped_mount_for_test(r"Q:\FolderRedirect", &root);
            Self {
                root,
                _mount: mount,
                user: Hive::isolated(HKCU),
                machine: Hive::isolated(HKLM),
            }
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    #[test]
    fn public_csidl_and_known_folder_paths_share_the_override_and_keep_defaults() {
        use crate::misc::{ole32, shell32};
        use crate::strings::{from_ansi, from_wide};
        let f = Fixture::new();
        f.user.set("Personal", USER);
        let guid = ole32::parse_guid_str(DOCS).unwrap();
        let mut raw = [0xa5u8; MAX_PATH_CHARS * 2 + 2];
        let mut path_a = [0xa5u8; MAX_PATH_CHARS + 2];
        unsafe {
            let dst = raw.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(
                shell32::SHGetFolderPathW(null_mut(), 5, null_mut(), 0, dst),
                S_OK
            );
            assert_eq!(from_wide(dst), USER);
            let dst_a = path_a.as_mut_ptr().add(1);
            assert_eq!(
                shell32::SHGetFolderPathA(null_mut(), 5, null_mut(), 0, dst_a),
                S_OK
            );
            assert_eq!(from_ansi(dst_a), USER);
            let encode = |s: &str| {
                crate::kernel32::string::wide_to_mb(0, 0, &to_wide_z(s), None)
                    .unwrap()
                    .0
            };
            let mut sub_a = vec![0xa5];
            sub_a.extend(encode("Café"));
            let expected = encode(&format!(r"{USER}\Café"));
            assert_eq!(
                shell32::SHGetFolderPathAndSubDirA(
                    null_mut(),
                    0x4005,
                    null_mut(),
                    0,
                    sub_a.as_ptr().add(1),
                    dst_a
                ),
                S_OK
            );
            assert_eq!(&path_a[1..1 + expected.len()], expected);
            assert_eq!((path_a[0], path_a[1 + expected.len()]), (0xa5, 0xa5));
            assert!(!f.root.join("current/Café").exists());
            assert_eq!(
                shell32::SHGetFolderPathW(null_mut(), 5, null_mut(), 1, dst),
                S_OK
            );
            let built_in = from_wide(dst);
            assert_ne!(built_in, USER);
            let mut path = null_mut();
            assert_eq!(
                shell32::SHGetKnownFolderPath(guid.as_ptr(), 0, null_mut(), &mut path),
                S_OK
            );
            assert_eq!(from_wide(path), USER);
            ole32::CoTaskMemFree(path.cast());
            assert_eq!(
                shell32::SHGetKnownFolderPath(guid.as_ptr(), DEFAULT_PATH, null_mut(), &mut path),
                S_OK
            );
            assert_eq!(from_wide(path), built_in);
            ole32::CoTaskMemFree(path.cast());
            let sub = to_wide_z(r"create\item");
            assert_eq!(
                shell32::SHGetFolderPathAndSubDirW(
                    null_mut(),
                    0x8005,
                    null_mut(),
                    0,
                    sub.as_ptr(),
                    dst
                ),
                S_OK
            );
            assert_eq!(from_wide(dst), format!(r"{USER}\create\item"));
            assert!(f.root.join("current/create/item").is_dir());
            assert_eq!((raw[0], raw[raw.len() - 1]), (0xa5, 0xa5));
            f.user.set("Personal", &format!(r"{USER}\absent"));
            assert_eq!(
                shell32::SHGetFolderPathW(null_mut(), 5, null_mut(), 0, dst),
                hresult_from_win32(err::ERROR_FILE_NOT_FOUND)
            );
            assert_eq!(dst.read_unaligned(), 0);
            assert_eq!(
                shell32::SHGetFolderPathAndSubDirA(
                    null_mut(),
                    5,
                    null_mut(),
                    0,
                    std::ptr::null(),
                    dst_a
                ),
                MISSING
            );
            assert_eq!(dst_a.read_unaligned(), 0);
            assert_eq!(
                shell32::SHGetKnownFolderPath(guid.as_ptr(), 0, null_mut(), &mut path),
                MISSING
            );
            assert!(path.is_null());
            assert!(!f.root.join("current/absent").exists());
        }
    }

    #[test]
    fn redirected_pidl_callers_round_trip_the_virtual_location() {
        use crate::misc::{ole32, shell32};
        use crate::strings::from_wide;
        let f = Fixture::new();
        f.user.set("Personal", USER);
        let guid = ole32::parse_guid_str(DOCS).unwrap();
        unsafe {
            let mut list = null_mut();
            let verify = |list: *mut u8| {
                assert!(!list.is_null());
                let mut path = [0u16; MAX_PATH_CHARS];
                let result = shell32::SHGetPathFromIDListW(list, path.as_mut_ptr());
                shell32::ILFree(list);
                assert_eq!(result, TRUE);
                assert_eq!(from_wide(path.as_ptr()), USER);
            };
            assert_eq!(
                shell32::SHGetKnownFolderIDList(guid.as_ptr(), 0, null_mut(), &mut list),
                S_OK
            );
            verify(list);
            assert_eq!(
                shell32::SHGetFolderLocation(null_mut(), 5, null_mut(), 0, &mut list),
                S_OK
            );
            verify(list);
            for name in ["shell:Personal".to_owned(), format!("shell:::{DOCS}")] {
                assert_eq!(
                    shell32::SHParseDisplayName(
                        to_wide_z(&name).as_ptr(),
                        null_mut(),
                        &mut list,
                        0,
                        null_mut()
                    ),
                    S_OK
                );
                verify(list);
            }
        }
    }

    #[test]
    fn concurrent_readers_see_complete_locations_during_guest_registry_updates() {
        let f = Fixture::new();
        f.user.set("Personal", USER);
        let start = std::sync::Barrier::new(4);
        std::thread::scope(|scope| {
            for _ in 0..3 {
                scope.spawn(|| {
                    start.wait();
                    for _ in 0..16 {
                        let path = csidl(5, null_mut(), 0, "").unwrap().unwrap();
                        assert!(matches!(path.as_str(), USER | PRESET));
                    }
                });
            }
            start.wait();
            for _ in 0..8 {
                f.user.set("Personal", PRESET);
                f.user.set("Personal", USER);
            }
        });
        assert_eq!(known(DOCS, null_mut(), 0), Ok(Some(USER.into())));
    }

    #[test]
    fn current_locations_follow_hive_precedence_and_ignore_fixed_or_foreign_requests() {
        let f = Fixture::new();
        assert_eq!(csidl(5, null_mut(), 0, ""), Ok(None));
        f.machine.set("Personal", PRESET);
        assert_eq!(csidl(5, null_mut(), 0, ""), Ok(Some(PRESET.into())));
        f.user.set("Personal", USER);
        assert_eq!(csidl(5, null_mut(), 0, ""), Ok(Some(USER.into())));
        assert_eq!(
            known(&DOCS.to_lowercase(), null_mut(), 0),
            Ok(Some(USER.into()))
        );
        assert_eq!(named("MY DOCUMENTS"), Ok(Some(USER.into())));
        assert_eq!(csidl(5, null_mut(), 1, ""), Ok(None));
        assert_eq!(known(DOCS, null_mut(), DEFAULT_PATH), Ok(None));
        assert_eq!(csidl(5, 1usize as HANDLE, 0, ""), Ok(None));
        assert_eq!(known(DOCS, usize::MAX as HANDLE, 0), Ok(None));
        f.user.set("Personal", PRESET);
        assert_eq!(known(DOCS, null_mut(), 0), Ok(Some(PRESET.into())));
        f.user.set("Common Documents", USER);
        assert_eq!(csidl(0x2e, null_mut(), 0, ""), Ok(None));
        f.machine.set("Common Documents", PRESET);
        assert_eq!(named("PublicDocuments"), Ok(Some(PRESET.into())));
        f.user.set("Windows", USER);
        f.machine.set("Common AppData", USER);
        assert_eq!(csidl(0x24, null_mut(), 0, ""), Ok(None));
        assert_eq!(csidl(0x23, null_mut(), 0, ""), Ok(None));
        f.user.set("Desktop", USER);
        assert_eq!(csidl(0, null_mut(), 0, ""), csidl(0x10, null_mut(), 0, ""));
        assert_eq!(named("desktop"), Ok(Some(USER.into())));
        f.user.set(DOWNLOADS, PRESET);
        assert_eq!(named("downloads"), Ok(Some(PRESET.into())));
        assert_eq!(known(DOWNLOADS, null_mut(), 0), Ok(Some(PRESET.into())));
        assert_eq!(csidl(0x47, null_mut(), 0, ""), Ok(None));
    }

    #[test]
    fn malformed_locations_do_not_create_a_truncated_or_replacement_spelling() {
        let f = Fixture::new();
        let target = format!(r"{USER}\unintended");
        let mut bytes: Vec<u8> = target.encode_utf16().flat_map(u16::to_le_bytes).collect();
        for tail in [&[0u8][..], &[0, 0xd8, 0, 0], &[0, 0, b'a', 0]] {
            bytes.extend_from_slice(tail);
            f.user.raw("Personal", 1, &bytes);
            assert_eq!(known(DOCS, null_mut(), CREATE), Err(BAD_DATA));
            bytes.truncate(bytes.len() - tail.len());
        }
        assert_eq!(fs::read_dir(f.root.join("current")).unwrap().count(), 0);
        f.user.raw("Personal", 2, &bytes);
        assert_eq!(known(DOCS, null_mut(), DONT_VERIFY), Ok(Some(target)));
        f.user.raw("Personal", 4, &0u32.to_le_bytes());
        assert_eq!(known(DOCS, null_mut(), 0), Ok(None));
    }

    #[test]
    fn redirected_creation_honors_dont_verify_and_creates_the_requested_subfolders() {
        let f = Fixture::new();
        let path = r"Q:\FolderRedirect\absent\new";
        f.user.set("Personal", path);
        assert_eq!(known(DOCS, null_mut(), 0), Err(MISSING));
        for flags in [DONT_VERIFY, DONT_VERIFY | CREATE] {
            assert_eq!(known(DOCS, null_mut(), flags), Ok(Some(path.into())));
            assert!(!f.root.join("absent").exists());
        }
        let combined = format!(r"{path}\Sub\Δ");
        assert_eq!(csidl(0x8005, null_mut(), 0, "Sub/Δ"), Ok(Some(combined)));
        assert!(f.root.join("absent/new/Sub/Δ").is_dir());
        assert_eq!(known(DOCS, null_mut(), CREATE), Ok(Some(path.into())));
        fs::write(f.root.join("absent/new/item"), b"keep").unwrap();
        assert_eq!(csidl(0x8005, null_mut(), 0, "item"), Err(NOT_DIRECTORY));
        assert_eq!(fs::read(f.root.join("absent/new/item")).unwrap(), b"keep");
    }

    #[test]
    fn default_creation_rejects_escaping_suffixes_before_making_directories() {
        let f = Fixture::new();
        assert_eq!(
            create_default(USER, r"..\preset\other", CREATE),
            Err(DENIED)
        );
        assert_eq!(
            create_default(USER, r"C:\destination", CREATE),
            Err(INVALID_NAME)
        );
        assert_eq!(create_default(USER, r"new\..\other", CREATE), Err(DENIED));
        assert!(!f.root.join("current/new").exists());
        assert!(!f.root.join("preset/other").exists());
        let target = format!(r"{USER}\new\sub");
        assert_eq!(
            create_default(USER, "new/sub", CREATE | DONT_VERIFY),
            Ok(target.clone())
        );
        assert!(!f.root.join("current/new").exists());
        assert_eq!(create_default(USER, "new/sub", CREATE), Ok(target));
        assert!(f.root.join("current/new/sub").is_dir());
    }

    #[test]
    fn invalid_redirects_never_escape_or_mutate_another_mount() {
        let f = Fixture::new();
        let _other = crate::path::tests::scoped_mount_for_test(
            r"Q:\FolderRedirect\current\other",
            &f.root.join("preset"),
        );
        let _pass = crate::path::tests::scoped_mount_for_test(r"Q:\Pass", Path::new("/"));
        assert_eq!(local_mount(r"Q:\Pass\item"), Err(err::ERROR_ACCESS_DENIED));
        f.user.set("Personal", USER);
        for sub in [
            r"..\preset\new",
            r"other\new",
            r"\\server\share",
            r"LPT2\file",
            r"COM².log\file",
            r"C:\x",
            "name:stream",
        ] {
            assert!(csidl(0x8005, null_mut(), 0, sub).is_err(), "{sub}");
        }
        for base in [
            r"relative\file",
            r"Q:relative",
            "/host/absolute",
            r"Q:\Pass\item",
            r"\\?\Q:\FolderRedirect\current\file",
            r"\\server\share\file",
            r"Q:\FolderRedirect\CON.txt",
            r"Q:\FolderRedirect\%Unknown%\file",
            r"Q:\FolderRedirect\..\escape",
        ] {
            f.user.set("Personal", base);
            assert!(known(DOCS, null_mut(), CREATE).is_err(), "{base}");
        }
        f.user
            .set("Personal", &format!(r"{USER}\{}", "x".repeat(260)));
        assert_eq!(known(DOCS, null_mut(), CREATE), Err(TOO_LONG));
        for name in ["current", "preset"] {
            assert_eq!(fs::read_dir(f.root.join(name)).unwrap().count(), 0);
        }
    }

    #[test]
    fn redirected_creation_rechecks_the_mount_and_refuses_swapped_symlinks() {
        let f = Fixture::new();
        let path = r"Q:\FolderRedirect\fresh\new";
        let plan = Directory::check(path, CREATE).unwrap().unwrap();
        {
            let _swap = crate::path::tests::scoped_mount_for_test(
                r"Q:\FolderRedirect",
                &f.root.join("preset"),
            );
            assert_eq!(plan.create(path), Err(DENIED));
        }
        assert!(!f.root.join("fresh").exists());
        std::os::unix::fs::symlink(f.root.join("preset"), f.root.join("fresh")).unwrap();
        assert_eq!(plan.create(path), Err(DENIED));
        f.user.set("Personal", path);
        assert_eq!(known(DOCS, null_mut(), CREATE), Err(DENIED));
        assert!(!f.root.join("preset/new").exists());
        let _protection = crate::path::tests::snapshot_protected_native_for_test();
        f.user.set("Personal", USER);
        crate::path::protect_native_file(&f.root.join("current/missing/resource"));
        assert_eq!(
            csidl(0x8005, null_mut(), 0, "missing/resource"),
            Err(DENIED)
        );
        assert!(!f.root.join("current/missing").exists());
        crate::path::protect_native_subtree(&f.root.join("current"));
        assert_eq!(csidl(0x8005, null_mut(), 0, "protected/item"), Err(DENIED));
        assert!(!f.root.join("current/protected").exists());
    }
}
