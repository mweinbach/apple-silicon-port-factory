//! Application compatibility registry semantics documented by Geoff
//! Chappell, SHGetAppCompatFlags, and ReactOS dll/win32/shlwapi/appcompat.c
//! (Copyright 2025 Katayama Hirofumi MZ, LGPL-2.0-or-later).
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{application_name, to_wide_z, Key, HKLM};
use crate::kernel32::{module, process};
use crate::misc::shell32;
use crate::types::*;
use crate::user32::window;
use std::ptr::null_mut;
use std::sync::{Arc, Mutex, OnceLock};

const WINDOW_FLAGS: u32 = 0x0100_0100;
const FLAGS: &[(&str, u32)] = &[
    ("CONTEXTMENU", 1),
    ("FLUSHNOWAITALWAYS", 1),
    ("DOCOBJECT", 2),
    ("CORELINTERNETENUM", 4),
    ("OLDCREATEVIEWWND", 4),
    ("WIN95DEFVIEW", 4),
    ("MYCOMPUTERFIRST", 8),
    ("OLDREGITEMGDN", 0x10),
    ("LOADCOLUMNHANDLER", 0x40),
    ("ANSI", 0x80),
    ("WIN95SHLEXEC", 0x200),
    ("STAROFFICE5PRINTER", 0x400),
    ("NOVALIDATEFSIDS", 0x800),
    ("FILEOPENNEEDSEXT", 0x1000),
    ("WIN95BINDTOOBJECT", 0x2000),
    ("IGNOREENUMRESET", 0x4000),
    ("ANSIDISPLAYNAMES", 0x10000),
    ("FILEOPENBOGUSCTRLID", 0x20000),
    ("FORCELFNIDLIST", 0x40000),
    ("RETURNALLATTRIBS", 0x0200_0000),
    ("NODEFVIEWMSGPUMP", 0x0400_0000),
];

fn matches_version(rule: &str, product: &str) -> bool {
    rule.split(';').any(|part| {
        if let Some(major) = part.strip_prefix('\x01') {
            product.split(['.', ',']).next() == Some(major)
        } else if let Some((prefix, _)) = part.split_once('*') {
            product.starts_with(prefix)
        } else {
            part == product
        }
    })
}

fn key_flags(key: &Key, image: &str, version: &OnceLock<Option<String>>) -> u32 {
    if let Some(required) = key.text("", Some("RequiredFile")) {
        let dir = image.rsplit_once(['\\', '/']).map_or("", |(s, _)| s);
        let mut path = [0u16; 260];
        let exists = unsafe {
            !shell32::PathCombineW(
                path.as_mut_ptr(),
                to_wide_z(dir).as_ptr(),
                to_wide_z(&required).as_ptr(),
            )
            .is_null()
                && shell32::PathFileExistsW(path.as_ptr()) != FALSE
        };
        if !exists {
            return 0;
        }
    }
    if let Some(rule) = key.text("", Some("Version")) {
        let product = version.get_or_init(|| shell32::version_string(image, "ProductVersion"));
        if !product
            .as_deref()
            .is_some_and(|actual| matches_version(&rule, actual))
        {
            return 0;
        }
    }
    // Only existence matters. The data may be any type, even REG_NONE.
    let mut flags = 0;
    for &(name, bit) in FLAGS {
        let mut bytes = 0;
        let status = unsafe {
            crate::advapi32::RegQueryValueExW(
                key.raw(),
                to_wide_z(name).as_ptr(),
                null_mut(),
                null_mut(),
                null_mut(),
                &mut bytes,
            )
        };
        if status == 0 {
            flags |= bit;
        }
    }
    flags
}

fn registry_flags(key: &Key, image: &str, version: &OnceLock<Option<String>>) -> u32 {
    let mut flags = key_flags(key, image, version);
    for index in 0..u32::MAX {
        let Some(name) = key.subkey_name(index) else {
            break;
        };
        if let Ok(child) = key.child(&name) {
            flags |= key_flags(&child, image, version);
        }
    }
    flags
}

unsafe fn filename_flags() -> u32 {
    // These registry entries target pre-5.0 subsystem versions only. The
    // runtime does not add application-specific executable name exceptions.
    if process::GetProcessVersion(0) >= 0x0005_0000 {
        return 0;
    }
    let mut path = [0u16; 260];
    let len = module::GetModuleFileNameW(null_mut(), path.as_mut_ptr(), path.len() as u32) as usize;
    if len == 0 || len >= path.len() {
        return 0;
    }
    let Ok(image) = String::from_utf16(&path[..len]) else {
        return 0;
    };
    let path = format!(
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\ShellCompatibility\Applications\{}",
        application_name(&image)
    );
    Key::open(HKLM, &path).map_or(0, |key| registry_flags(&key, &image, &OnceLock::new()))
}

unsafe fn class_flags() -> u32 {
    for hwnd in window::top_level_windows() {
        let mut name = [0u16; 256];
        let len = window::GetClassNameW(hwnd as HWND, name.as_mut_ptr(), name.len() as i32);
        if len > 0 {
            let class = String::from_utf16_lossy(&name[..len as usize]).to_ascii_lowercase();
            if class.starts_with("bosa_sdm_") || class.starts_with("file open message window") {
                return WINDOW_FLAGS;
            }
        }
    }
    0
}

#[derive(Default)]
struct Flags {
    image: OnceLock<u32>,
    class: OnceLock<u32>,
}

#[derive(Default)]
struct FlagCache(Mutex<Option<(u64, Arc<Flags>)>>);

impl FlagCache {
    fn generation(&self, epoch: impl FnOnce() -> u64) -> Arc<Flags> {
        let mut slot = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let epoch = epoch();
        if let Some((known, values)) = slot.as_ref() {
            if *known == epoch {
                return Arc::clone(values);
            }
        }
        let values = Arc::new(Flags::default());
        *slot = Some((epoch, Arc::clone(&values)));
        values
    }
}

// Resolve the registry and USER32 after dropping the generation lock.
// An in-flight query may finish against its old cache after a flush, but
// cannot publish the stale flags into a newer generation.
pub(in crate::misc::shlwapi) unsafe extern "win64" fn SHGetAppCompatFlags(mask: u32) -> u32 {
    static CACHE: FlagCache = FlagCache(Mutex::new(None));
    let saved = crate::teb::last_error();
    let flags = CACHE.generation(crate::kernel32::legacy::appcompat_epoch);
    // The mask initializes each source independently. Return all cached bits.
    if crate::try_loader().is_some() && FLAGS.iter().any(|&(_, bit)| mask & bit != 0) {
        flags.image.get_or_init(|| filename_flags());
    }
    if mask & WINDOW_FLAGS != 0 {
        flags.class.get_or_init(|| class_flags());
    }
    crate::teb::set_last_error(saved);
    flags.image.get().copied().unwrap_or(0) | flags.class.get().copied().unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::super::{
        tests::{put, Keys},
        HKCU,
    };
    use super::*;

    #[test]
    fn flush_retires_both_sources_and_isolates_late_writers() {
        let cache = FlagCache::default();
        let old = cache.generation(|| 7);
        old.image.set(1).unwrap();
        assert_eq!(cache.generation(|| 7).image.get(), Some(&1));
        let current = cache.generation(|| 8);
        old.class.set(WINDOW_FLAGS).unwrap();
        assert_eq!(current.image.get(), None);
        assert_eq!(current.class.get(), None);
        current.image.set(4).unwrap();
        assert_eq!(cache.generation(|| 8).image.get(), Some(&4));
    }

    #[test]
    fn compat_keys_check_each_version_and_combine_presence_bits() {
        unsafe {
            let mut keys = Keys::default();
            let root = keys.create(HKCU, r"Software\ShellFlagsTest_3d94");
            put(&root, "ANSI", "0");
            let sub = keys.create(HKCU, r"Software\ShellFlagsTest_3d94\Legacy");
            put(&sub, "Version", "2.0;5.1*;\x017");
            put(&sub, "IGNOREENUMRESET", "");
            for (product, expected) in [
                ("5.10.11", 0x4080),
                ("7,0", 0x4080),
                ("7.3", 0x4080),
                ("2.0", 0x4080),
                ("20", 0x80),
            ] {
                assert_eq!(
                    registry_flags(&root, "", &OnceLock::from(Some(product.to_owned()))),
                    expected
                );
            }
            crate::teb::set_last_error(0xdead);
            SHGetAppCompatFlags(0);
            assert_eq!(crate::teb::last_error(), 0xdead);
        }
    }
}
