//! Guest registration for a pre-staged System32 IME. Based on Wine
//! 12.0-rc2 dlls/imm32/{imm.c,tests/imm32.c}, copyright 1998 Patrik
//! Stridvall, 2002, 2003, 2007 CodeWeavers and Aric Stewart,
//! 2008 Michael Jung.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use crate::advapi32::{RegCloseKey, RegCreateKeyExW, RegDeleteKeyW, RegSetValueExW};
use crate::misc::version::{query_ver_node, version_resource};
use crate::strings::to_wide_z;
use crate::types::{err, HANDLE, LPCSTR, LPCWSTR};
use crate::user32::guest;
use std::fs::OpenOptions;
use std::os::unix::fs::{FileExt, MetadataExt, OpenOptionsExt};
use std::ptr::null_mut;

const HKLM: HANDLE = 0x8000_0002usize as HANDLE;
const KEY_WRITE: u32 = 0x20006;
const REG_SZ: u32 = 1;
const REG_CREATED_NEW_KEY: u32 = 1;
const REG_OPENED_EXISTING_KEY: u32 = 2;

fn translation(block: &[u8]) -> Option<u16> {
    let (offset, length, string) = query_ver_node(block, r"\VarFileInfo\Translation")?;
    if string || length < 4 || length % 4 != 0 {
        return None;
    }
    // Each translation is a LANGID followed by a code page. MAKELONG
    // keeps just the first LANGID, even if the PE has several locales.
    let value = block.get(offset..offset.checked_add(length)?)?;
    let language = u16::from_le_bytes([value[0], value[1]]);
    (language != 0).then_some(language)
}

// A mount can be under the platform's symlinked temporary directory.
// Resolve only that trusted anchor. The suffix supplied by the guest
// stays uncanonicalized for O_NOFOLLOW_ANY at the actual open.
pub(in crate::misc::imm32) fn anchored_path(path: &str) -> Option<std::path::PathBuf> {
    let host = crate::misc::shell32::checked_host(path, false).ok()?;
    let (_, root) = crate::path::list_mounts().into_iter().find(|(prefix, _)| {
        path.get(..prefix.len())
            .is_some_and(|p| p.eq_ignore_ascii_case(prefix))
            && path.as_bytes().get(prefix.len()) == Some(&b'\\')
    })?;
    let suffix = host.strip_prefix(&root).ok()?;
    if !suffix
        .components()
        .all(|c| matches!(c, std::path::Component::Normal(_)))
    {
        return None;
    }
    let anchor = root.canonicalize().ok()?;
    let resolved = anchor.join(suffix);
    (anchor.parent().is_some() && !crate::path::is_host_private_keystore_path(&resolved))
        .then_some(resolved)
}

fn file_language(path: &str) -> Option<u16> {
    // Use one pinned, read-only descriptor throughout. No host input
    // method, LoadLibrary, DllMain or ImeInquire runs at registration.
    let host = anchored_path(path)?;
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW_ANY | libc::O_NONBLOCK)
        .open(host)
        .ok()?;
    let metadata = file.metadata().ok()?;
    if !metadata.is_file() || metadata.nlink() != 1 {
        return None;
    }
    let mut dos = [0; 64];
    file.read_exact_at(&mut dos, 0).ok()?;
    if !dos.starts_with(b"MZ") {
        return None;
    }
    let pe = u32::from_le_bytes(dos[60..].try_into().ok()?);
    let mut coff = [0; 26];
    file.read_exact_at(&mut coff, u64::from(pe)).ok()?;
    // PE32+ x86-64 DLL. The shared version parser checks all resource
    // directory bounds. ImmLoadIME later verifies the provider exports.
    if !coff.starts_with(b"PE\0\0\x64\x86")
        || u16::from_le_bytes([coff[22], coff[23]]) & 0x2000 == 0
        || coff[24..26] != [0x0b, 0x02]
    {
        return None;
    }
    translation(&version_resource(&file, &[0x409, 0]).ok()?)
}

fn layout_key(hkl: u32) -> Vec<u16> {
    to_wide_z(&format!(
        r"SYSTEM\CurrentControlSet\Control\Keyboard Layouts\{hkl:08x}"
    ))
}

unsafe fn write_string(key: HANDLE, name: &str, text: &str) -> Result<(), u32> {
    let data = to_wide_z(text);
    let status = RegSetValueExW(
        key,
        to_wide_z(name).as_ptr(),
        0,
        REG_SZ,
        data.as_ptr().cast(),
        (data.len() * 2) as u32,
    );
    if status == 0 {
        Ok(())
    } else {
        Err(status)
    }
}

// RegCreateKeyExW decides ownership under the guest registry lock.
// A separate lookup before creating the key could overwrite another
// thread's registration. Never mutate or roll back a preexisting key.
unsafe fn register(
    language: u16,
    initialize: impl FnOnce(HANDLE) -> Result<(), u32>,
) -> Result<usize, u32> {
    for slot in 0xe020u32..0xefff {
        let hkl = (slot << 16) | u32::from(language);
        let path = layout_key(hkl);
        let mut key = null_mut();
        let mut disposition = 0;
        let status = RegCreateKeyExW(
            HKLM,
            path.as_ptr(),
            0,
            null_mut(),
            0,
            KEY_WRITE,
            null_mut(),
            &mut key,
            &mut disposition,
        );
        if status != 0 {
            return Err(status);
        }
        if disposition != REG_CREATED_NEW_KEY {
            RegCloseKey(key);
            if disposition == REG_OPENED_EXISTING_KEY {
                continue;
            }
            return Err(err::ERROR_INVALID_DATA);
        }
        let result = initialize(key);
        RegCloseKey(key);
        if let Err(error) = result {
            let cleanup = RegDeleteKeyW(HKLM, path.as_ptr());
            if cleanup != 0 {
                log::warn!(
                    "ImmInstallIME failed to remove incomplete layout {hkl:08x}, error {cleanup}"
                );
            }
            return Err(error);
        }
        return Ok(hkl as usize);
    }
    Err(err::ERROR_NO_MORE_ITEMS)
}

unsafe fn install(file: LPCSTR, description: LPCSTR, ansi: bool) -> Result<usize, u32> {
    let invalid = err::ERROR_INVALID_PARAMETER;
    let file = guest::text(file, ansi, 260).ok_or(invalid)?;
    let description = guest::text(description, ansi, 260).ok_or(invalid)?;
    if file.is_empty() {
        return Err(invalid);
    }
    let Some(path) = super::provider_path(&file) else {
        log::warn!("ImmInstallIME requires a pre-staged guest System32 .ime or .dll");
        return Err(err::ERROR_NOT_SUPPORTED);
    };
    let language = file_language(&path).ok_or(invalid)?;
    let (_, name) = path.rsplit_once('\\').ok_or(invalid)?;
    register(language, |key| {
        write_string(key, "Ime File", &name.to_ascii_uppercase())?;
        write_string(key, "Layout Text", &description)
    })
}

fn finish(result: Result<usize, u32>) -> usize {
    result.unwrap_or_else(|error| {
        crate::teb::set_last_error(error);
        0
    })
}

pub unsafe extern "win64" fn ImmInstallIMEA(file: LPCSTR, description: LPCSTR) -> usize {
    finish(install(file, description, true))
}

pub unsafe extern "win64" fn ImmInstallIMEW(file: LPCWSTR, description: LPCWSTR) -> usize {
    finish(install(file.cast(), description.cast(), false))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(name: &str, data: &[u8], child: &[u8]) -> Vec<u8> {
        let mut out = vec![0u8; 6];
        out[2..4].copy_from_slice(&(data.len() as u16).to_le_bytes());
        out.extend(to_wide_z(name).into_iter().flat_map(u16::to_le_bytes));
        out.resize((out.len() + 3) & !3, 0);
        out.extend_from_slice(data);
        out.extend_from_slice(child);
        let size = out.len() as u16;
        out[0..2].copy_from_slice(&size.to_le_bytes());
        out
    }

    #[test]
    fn first_binary_translation_must_be_complete() {
        let block = |value: &[u8]| {
            let langs = node("Translation", value, &[]);
            let var = node("VarFileInfo", &[], &langs);
            node("VS_VERSION_INFO", &[], &var)
        };
        let data = block(&[0x11, 4, 0xb0, 4, 9, 4, 0xe4, 4]);
        assert_eq!(translation(&data), Some(0x411));
        for n in 0..data.len() {
            assert_eq!(translation(&data[..n]), None);
        }
        assert_eq!(translation(&block(&[0, 0, 0xb0, 4])), None);
        assert_eq!(translation(&block(&[9, 4])), None);
        assert_eq!(translation(&block(&[9, 4, 0xe4, 4, 0])), None);
        assert_eq!(translation(&block(&[])), None);
    }

    #[test]
    fn second_value_failure_releases_only_the_new_slot() {
        use crate::misc::imm32::layout;
        unsafe {
            let write = |key| write_string(key, "Ime File", "FIXTURE.IME");
            let first = register(0x7ff1, write).unwrap();
            let second = register(0x7ff1, write).unwrap();
            assert_ne!(first, second);
            assert_eq!(RegDeleteKeyW(HKLM, layout_key(second as u32).as_ptr()), 0);
            let failure = register(0x7ff1, |key| {
                write(key)?;
                Err(err::ERROR_ACCESS_DENIED)
            });
            assert_eq!(failure, Err(err::ERROR_ACCESS_DENIED));
            assert_eq!(
                layout::value(first, "Ime File").as_deref(),
                Some("FIXTURE.IME")
            );
            assert_eq!(layout::value(second, "Ime File"), None);
            let retry = register(0x7ff1, write).unwrap();
            assert_eq!(retry, second);
            for id in [first, retry] {
                assert_eq!(RegDeleteKeyW(HKLM, layout_key(id as u32).as_ptr()), 0);
            }
        }
    }

    #[test]
    fn invalid_strings_and_non_system_paths_cannot_register() {
        unsafe {
            assert_eq!(
                ImmInstallIMEA(std::ptr::null(), c"label".as_ptr().cast()),
                0
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            let path = to_wide_z(r"C:\Temp\test.ime");
            assert_eq!(ImmInstallIMEW(path.as_ptr(), to_wide_z("test").as_ptr()), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
            assert_eq!(ImmInstallIMEW(path.as_ptr(), std::ptr::null()), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
        }
    }
}
