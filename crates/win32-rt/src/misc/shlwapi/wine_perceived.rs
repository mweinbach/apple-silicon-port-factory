//! Perceived file types. ABI and null-extension behavior from Wine 12.0-rc2
//! dlls/shlwapi/assoc.c, Copyright 2002 Jon Griffiths.
//! include/shtypes.idl, Copyright 1999 Juergen Schmied and 2003 Alexandre Julliard.
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! Wine leaves the lookup unimplemented. Follow Microsoft Learn's
//! AssocGetPerceivedType and PERCEIVED contracts for precedence and results.

use crate::misc::{shcore, shell32};
use crate::strings::to_wide_z;
use crate::types::*;
use std::ptr::null_mut;

const NOT_FOUND: HRESULT = 0x8007_0002u32 as HRESULT;
const CUSTOM: i32 = -3;
const UNSPECIFIED: i32 = -2;
const SOFTCODED: DWORD = 0x01;
const HARDCODED: DWORD = 0x02;
const NATIVE_SUPPORT: DWORD = 0x04;
const GDIPLUS: DWORD = 0x10;
const WMSDK: DWORD = 0x20;
const ZIPFOLDER: DWORD = 0x40;

// PERCEIVED_TYPE_UNKNOWN (0) is a cache sentinel, never a lookup result.
const TYPES: &[(i32, &str)] = &[
    (-1, "folder"),
    (1, "text"),
    (2, "image"),
    (3, "audio"),
    (4, "video"),
    (5, "compressed"),
    (6, "document"),
    (7, "system"),
    (8, "application"),
    (9, "gamemedia"),
    (10, "contacts"),
];

// Deliberately limit built-ins to documented Windows formats. The Shell's
// "Perceived Types", GDI+ "Using Image Encoders and Decoders", Windows
// Media Format SDK "File Name Extension Guidelines" and "Reader Object"
// describe these image/audio/video families. ZIP is a folder handler.
fn built_in(extension: &str) -> Option<(&'static str, DWORD)> {
    let (kind, provider) = match extension.to_ascii_lowercase().as_str() {
        ".bmp" | ".gif" | ".jpg" | ".jpeg" | ".png" | ".tif" | ".tiff" => {
            ("image", NATIVE_SUPPORT | GDIPLUS)
        }
        ".wma" | ".mp3" => ("audio", NATIVE_SUPPORT | WMSDK),
        ".wmv" => ("video", NATIVE_SUPPORT | WMSDK),
        ".zip" => ("compressed", ZIPFOLDER),
        _ => return None,
    };
    Some((kind, HARDCODED | provider))
}

fn lookup(extension: &str) -> Option<(i32, DWORD, String)> {
    // The input is an extension, never a full path or arbitrary HKCR subkey.
    if !extension.starts_with('.') || extension.len() == 1 || extension.contains(['\\', '/', ':']) {
        return None;
    }
    let (name, flags) = match built_in(extension) {
        Some((kind, provider)) => (kind.to_owned(), provider),
        None => {
            let kind = super::assoc::class_value(extension, "PerceivedType")?;
            if kind.trim().is_empty() {
                return None;
            }
            (kind, SOFTCODED)
        }
    };
    if let Some(&(id, standard)) = TYPES
        .iter()
        .find(|&&(_, kind)| kind.eq_ignore_ascii_case(&name))
    {
        Some((id, flags, standard.to_owned()))
    } else {
        Some((CUSTOM, flags, name))
    }
}

pub unsafe extern "win64" fn AssocGetPerceivedType(
    extension: LPCWSTR,
    kind: *mut i32,
    flags: *mut DWORD,
    name: *mut LPWSTR,
) -> HRESULT {
    if !shell32::accessible(kind, 1, true)
        || !shell32::accessible(flags, 1, true)
        || (!name.is_null() && !shell32::accessible(name, 1, true))
    {
        return E_POINTER;
    }
    // No output may clobber another output's allocated pointer.
    let outputs = [(kind as usize, 4), (flags as usize, 4), (name as usize, 8)];
    for (i, &(start, n)) in outputs.iter().enumerate() {
        if start != 0
            && outputs[..i]
                .iter()
                .any(|&(other, m)| start < other + m && other < start + n)
        {
            return E_INVALIDARG;
        }
    }

    // A registry key component is limited to 255 WCHARs. Snapshot before
    // clearing the outputs so that an aliased input remains readable.
    let input = if extension.is_null() {
        Err(NOT_FOUND)
    } else {
        match shell32::checked_units(extension, 256) {
            Err(_) => Err(E_POINTER),
            Ok(units) if units.len() == 256 => Err(E_INVALIDARG),
            Ok(units) => String::from_utf16(&units).map_err(|_| E_INVALIDARG),
        }
    };
    kind.write_unaligned(UNSPECIFIED);
    flags.write_unaligned(0);
    if !name.is_null() {
        name.write_unaligned(null_mut());
    }
    let extension = match input {
        Ok(value) => value,
        Err(hr) => return hr,
    };
    let Some((id, source, label)) = lookup(&extension) else {
        return NOT_FOUND;
    };
    if !name.is_null() {
        // SHStrDupW returns a distinct CoTaskMem allocation for the caller.
        let hr = shcore::SHStrDupW(to_wide_z(&label).as_ptr(), name);
        if hr < 0 {
            return hr;
        }
    }
    kind.write_unaligned(id);
    flags.write_unaligned(source);
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32 as reg;
    use crate::misc::ole32::CoTaskMemFree;
    use crate::strings::{from_wide, write_wide_buf};
    use std::ptr::null;

    const HKCR: HANDLE = 0x8000_0000usize as HANDLE;

    #[test]
    fn perceived_registration_and_builtin_types_use_unaligned_outputs() {
        let entry: unsafe extern "win64" fn(LPCWSTR, *mut i32, *mut DWORD, *mut LPWSTR) -> HRESULT =
            AssocGetPerceivedType;
        assert_eq!(
            crate::lookup("shlwapi.dll", "AssocGetPerceivedType"),
            Some(entry as *const ())
        );
        unsafe {
            for (ext, tag, provider, text) in [
                (".JpG", 2, 0x16, "image"),
                (".bmp", 2, 0x16, "image"),
                (".MP3", 3, 0x26, "audio"),
                (".wmv", 4, 0x26, "video"),
                (".zip", 5, 0x42, "compressed"),
            ] {
                let mut raw = [0xa5u8; 36];
                let input = raw.as_mut_ptr().add(1).cast::<u16>();
                let kind = raw.as_mut_ptr().add(17).cast::<i32>();
                let flags = raw.as_mut_ptr().add(21).cast::<DWORD>();
                let name = raw.as_mut_ptr().add(25).cast::<LPWSTR>();
                assert!(write_wide_buf(ext, input, 8).0);
                assert_eq!(entry(input, kind, flags, name), S_OK);
                assert_eq!(kind.read_unaligned(), tag);
                assert_eq!(flags.read_unaligned(), provider);
                let label = name.read_unaligned();
                assert!(!label.is_null());
                assert_eq!(from_wide(label), text);
                assert_eq!(entry(input, kind, flags, name), S_OK);
                let second = name.read_unaligned();
                assert_ne!(label, second);
                CoTaskMemFree(label.cast());
                CoTaskMemFree(second.cast());
                assert_eq!(entry(input, kind, flags, null_mut()), S_OK);
                assert_eq!((raw[0], raw[33]), (0xa5, 0xa5));
            }
        }
    }

    #[test]
    fn registered_perceived_types_keep_custom_spelling_and_do_not_cache_misses() {
        const HKCU: HANDLE = 0x8000_0001usize as HANDLE;
        struct Extension(Vec<u16>, HANDLE);
        impl Drop for Extension {
            fn drop(&mut self) {
                unsafe {
                    reg::RegDeleteTreeW(self.1, self.0.as_ptr());
                }
            }
        }
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let ext = to_wide_z(&format!(".test_perceived_{nonce}"));
        unsafe {
            let mut handle = null_mut();
            let mut disposition = 0;
            assert_eq!(
                reg::RegCreateKeyExW(
                    HKCR,
                    ext.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    2,
                    null_mut(),
                    &mut handle,
                    &mut disposition
                ),
                0
            );
            assert_eq!(disposition, 1);
            let ext = Extension(ext, HKCR);
            assert_eq!(reg::RegCloseKey(handle), 0);
            let field = to_wide_z("PerceivedType");
            let mut kind = 99;
            let mut flags = 99;
            let mut name = usize::MAX as LPWSTR;
            assert_eq!(
                AssocGetPerceivedType(ext.0.as_ptr(), &mut kind, &mut flags, &mut name),
                NOT_FOUND
            );
            assert_eq!((kind, flags, name), (-2, 0, null_mut()));
            for (registered, id, expected) in [
                ("TeXt", 1, "text"),
                ("document", 6, "document"),
                ("SYSTEM", 7, "system"),
                ("application", 8, "application"),
                ("gamemedia", 9, "gamemedia"),
                ("contacts", 10, "contacts"),
                ("image", 2, "image"),
                ("folder", -1, "folder"),
                ("CustomΩ", -3, "CustomΩ"),
            ] {
                let value = to_wide_z(registered);
                assert_eq!(
                    reg::RegSetKeyValueW(
                        HKCR,
                        ext.0.as_ptr(),
                        field.as_ptr(),
                        1,
                        value.as_ptr().cast(),
                        (value.len() * 2) as DWORD
                    ),
                    0
                );
                assert_eq!(
                    AssocGetPerceivedType(ext.0.as_ptr(), &mut kind, &mut flags, &mut name),
                    S_OK
                );
                assert_eq!((kind, flags), (id, 1));
                assert_eq!(from_wide(name), expected);
                CoTaskMemFree(name.cast());
            }
            // Per-user classes shadow HKCR. Removing the override must
            // expose the previous registration without a cache reset.
            let user = Extension(
                to_wide_z(&format!(r"Software\Classes\.test_perceived_{nonce}")),
                HKCU,
            );
            let value = to_wide_z("audio");
            assert_eq!(
                reg::RegSetKeyValueW(
                    HKCU,
                    user.0.as_ptr(),
                    field.as_ptr(),
                    1,
                    value.as_ptr().cast(),
                    (value.len() * 2) as DWORD
                ),
                0
            );
            assert_eq!(
                AssocGetPerceivedType(ext.0.as_ptr(), &mut kind, &mut flags, &mut name),
                S_OK
            );
            assert_eq!((kind, flags), (3, 1));
            assert_eq!(from_wide(name), "audio");
            CoTaskMemFree(name.cast());
            drop(user);
            assert_eq!(
                AssocGetPerceivedType(ext.0.as_ptr(), &mut kind, &mut flags, &mut name),
                S_OK
            );
            assert_eq!((kind, flags), (-3, 1));
            assert_eq!(from_wide(name), "CustomΩ");
            CoTaskMemFree(name.cast());
            let invalid = 7u32;
            assert_eq!(
                reg::RegSetKeyValueW(
                    HKCR,
                    ext.0.as_ptr(),
                    field.as_ptr(),
                    4,
                    (&invalid as *const u32).cast(),
                    4
                ),
                0
            );
            assert_eq!(
                AssocGetPerceivedType(ext.0.as_ptr(), &mut kind, &mut flags, &mut name),
                NOT_FOUND
            );
            assert_eq!((kind, flags, name), (-2, 0, null_mut()));
        }
    }

    #[test]
    fn insufficient_output_storage_preserves_other_outputs() {
        unsafe {
            let ext = to_wide_z(".png");
            let raw = crate::heap::alloc(3, true);
            assert!(!raw.is_null());
            let mut kind = 42;
            let mut flags = 91;
            let mut name = usize::MAX as LPWSTR;
            assert_eq!(
                AssocGetPerceivedType(ext.as_ptr(), raw.cast(), &mut flags, &mut name),
                E_POINTER
            );
            assert_eq!(
                AssocGetPerceivedType(ext.as_ptr(), &mut kind, raw.cast(), &mut name),
                E_POINTER
            );
            assert_eq!(
                AssocGetPerceivedType(ext.as_ptr(), &mut kind, &mut flags, raw.cast()),
                E_POINTER
            );
            assert_eq!((kind, flags, name), (42, 91, usize::MAX as LPWSTR));
            assert!(crate::heap::free(raw));
        }
    }

    #[test]
    fn malformed_extension_and_missing_outputs_fail_without_allocating() {
        unsafe {
            let mut kind = 0;
            let mut flags = 0;
            let mut name = null_mut();
            let ext = to_wide_z(".png");
            assert_eq!(
                AssocGetPerceivedType(ext.as_ptr(), null_mut(), &mut flags, &mut name),
                E_POINTER
            );
            assert_eq!(
                AssocGetPerceivedType(ext.as_ptr(), &mut kind, null_mut(), &mut name),
                E_POINTER
            );
            assert_eq!(
                AssocGetPerceivedType(usize::MAX as LPCWSTR, &mut kind, &mut flags, &mut name),
                E_POINTER
            );
            assert_eq!((kind, flags, name), (-2, 0, null_mut()));
            assert_eq!(
                AssocGetPerceivedType(null(), &mut kind, &mut flags, &mut name),
                NOT_FOUND
            );
            assert_eq!(
                AssocGetPerceivedType(
                    to_wide_z(".jpeg\\extra").as_ptr(),
                    &mut kind,
                    &mut flags,
                    &mut name
                ),
                NOT_FOUND
            );
            assert_eq!(
                AssocGetPerceivedType([0xd800u16, 0].as_ptr(), &mut kind, &mut flags, &mut name),
                E_INVALIDARG
            );
            assert_eq!((kind, flags, name), (-2, 0, null_mut()));
        }
    }
}
